# 批 N 四级（批准提案的前置条件）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 批准在途提案时可以（自动审恒）声明「确认时看到的目标置顶态」，apply 事务内不符即拒——REST 答 409、提案与目标都不动；详情页带上该前置条件并在 409 时提示重读；自动审的「判定到应用」窄窗口关掉。

**Architecture:** 存储契约 `apply_memory_proposal` 加第 4 参 `expected_target_pinned: Option<bool>`，两后端各三道纵深（读后比对 / 条件下沉目标 UPDATE 的 WHERE / 0 行臂重读归因）→ `CoreError::Stale`；记忆服务新增 `set_status_with_expectation`（既有 `set_status` 转调 `None`）；自动审带 `Some(false)`；REST 请求体加 additive 键并映射 409；详情页带键、409 提示重读。

**Tech Stack:** Rust（rusqlite / sqlx 双后端、axum handler、集成测试）；原生 ES Module 前端（零构建链）；`scripts/ui-verify.sh`（playwright-core 无头 Chromium）。

**Spec:** `docs/specs/2026-12-18-pinned-apply-precondition.md`

## Global Constraints

- 零 schema、零新依赖；REST 请求键 `expected_target_pinned` additive（不带键 = 现状逐位相同）；一个 i18n 键 `mem.st.stale`（zh / en 两表）。
- 期望只对「批准在途提案」有对象：记忆服务其余路径带 `Some` → `CoreError::Invalid`；存储层 `None` 恒真、0 行臂不重读。
- 注释 ≤3 行 rustdoc、不写里程碑编号考古注释。
- 不在工作树里建 `target/`；cargo 一律带 `CARGO_TARGET_DIR=/private/tmp/lt-n4-target` 与 `--manifest-path /private/tmp/lt-n4-wt/Cargo.toml`，不 `cd`。**`scripts/test-all.sh` 那条命令同样必须带 `CARGO_TARGET_DIR`**（脚本不自带，上一批漏带在工作树里长出 16G `target/`）。
- git 一律 `git -C /private/tmp/lt-n4-wt …`，不设 `GIT_DIR`；每次提交后核对分支、父提交与 status。
- 提交信息中文；不推送、不合并。
- 代码块按「锚点整行恰一次」机械套用（替换 / 锚点后插入 / 文末追加 / 脚本）；干跑从 `git archive HEAD` 导出干净树再套块，新文本块套用后须 rustfmt 稳定；锚点行号对 `b6d54bc5` 仅作导航。
- PG 用例要两臂都跑：裸 `cargo test` 前用下方 `pg_env` 从全量脚本抽缺省 DSN 并 export（不手打、不打印、不进任何提交物）；输出里出现连接串一律打码 `sed -E 's#(postgres(ql)?://)[^@ ]+@#\1***@#g'`。
- 审查在跑时不在同一检出上做变异；变异放在 `git archive` 导出的单独树。
- 行为门不适用（规格 §四：无 LLM prompt、解析语义、检索可见性改动）。

```bash
pg_env() { eval "$(sed -n '91,94p' /private/tmp/lt-n4-wt/scripts/test-all.sh)"; }
```

---

### Task 1: 存储契约加参 + `CoreError::Stale` + 两后端前置条件 + 双后端用例

**Files:**
- Modify: `crates/lingtai-types/src/model.rs:657-659`（`CoreError` 加变体）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:275-280`（契约 rustdoc；签名由脚本加参）
- Modify: `crates/lingtai-store/src/sqlite/memories.rs:655-660`（rustdoc）、`:690-735`（读后比对 + 两条 UPDATE + 0 行臂）、`:968-974`（消息函数旁加两个函数）
- Modify: `crates/lingtai-store/src/sqlite/mod.rs:289-291`、`crates/lingtai-store/src/pg/mod.rs:53-55`（再导出 / 导入清单）
- Modify: `crates/lingtai-store/src/pg/memories.rs:663-668`（rustdoc）、`:698-757`（读后比对 + 两条 UPDATE + 0 行臂）、`:1009-1010`（归因函数，插在 `fetch_memory_tx` 之前——`impl` 块止于 `:1000`）
- Modify（脚本加参，32 处）: 声明 `backend/trait_def.rs:281`；实现 `sqlite/memories.rs:660`、`pg/memories.rs:668`；桥 `sqlite/backend_bridge.rs:294` / `:304`、`pg/backend_bridge.rs:163` / `:169`；视图 `views.rs:330` / `:337`；测试桩 `crates/lingtai-graph/tests/graph_hits.rs:997` / `:1003`、`crates/lingtai-memory/tests/hybrid.rs:5317` / `:5323`、`crates/lingtai-mcp/tests/direct.rs:1211` / `:1217`；测试调用 `dual_tests/pinned.rs:92` / `:108`、`dual_tests/memories.rs:699` / `:830` / `:888` / `:916` / `:924` / `:934` / `:937`、`sqlite/tests/handoffs_proposals.rs:491` / `:556` / `:605` / `:626` / `:634` / `:643` / `:646`；生产调用 `crates/lingtai-memory/src/service.rs:219`（本任务机械补 `None` 保持可编译，Task 2 Step 7 换成期望）
- Test: `crates/lingtai-store/src/dual_tests/pinned.rs`（文末追加）

**Interfaces:**
- Consumes: 既有 `fetch_memory(&Connection, id)`（`sqlite/memories.rs:957`）与 `fetch_memory_tx(&mut Transaction, id)`（`pg/memories.rs:1010`）；`illegal_archived_msg` 的跨后端复用路径（`sqlite/mod.rs:289-291` 再导出 → `pg/mod.rs:53-55` 导入）。
- Produces: `CoreError::Stale(String)`（Display `stale state: {0}`）；`StoreBackend::apply_memory_proposal(&self, proposal_id: &str, actor: &str, reason: &str, expected_target_pinned: Option<bool>) -> anyhow::Result<Memory>`；`pub(crate) fn stale_pinned_msg(id: &str, expected: bool) -> String`。

- [ ] **Step 1（文末追加）：双后端用例 `crates/lingtai-store/src/dual_tests/pinned.rs`**

```rust

/// 应用提案的置顶前置条件（知情确认）：`Some(x)` 与目标现值不符 →
/// `Stale`，提案与目标都不动、无快照残留；相符即应用；`None` = 不比对
/// （置顶目标上人工批准的既有路径）。
#[tokio::test]
async fn apply_precondition_checks_target_pinned() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("前置条件验证之前的原始正文")).await.unwrap();
        b.set_status(&m.id, MemoryStatus::Active, "human:hjx", "activate")
            .await
            .unwrap();
        // 激活本身就落一条版本快照——「判负零副作用」比的是版本数不变
        let vers_before = b.list_versions(&m.id).await.unwrap().len();

        // 未置顶目标 × 期望已置顶 → Stale，零副作用
        let edit = b
            .propose_memory_edit(&m.id, &patch_of("前置条件通过后改写的正文"))
            .await
            .unwrap();
        let err = b
            .apply_memory_proposal(&edit.id, "human:hjx", "approved", Some(true))
            .await
            .expect_err("期望不符应拒");
        assert!(
            matches!(
                err.downcast_ref::<CoreError>(),
                Some(CoreError::Stale(_))
            ),
            "[{name}] 期望不符 → Stale：{err}"
        );
        let still = b.get_memory_quiet(&edit.id).await.unwrap().unwrap();
        assert_eq!(
            still.status,
            MemoryStatus::Pending,
            "[{name}] 提案仍 pending"
        );
        let target = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(target.body, m.body, "[{name}] 目标正文不动");
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            vers_before,
            "[{name}] 判负无快照残留"
        );

        // 相符（期望未置顶 × 目标未置顶）→ 应用
        let applied = b
            .apply_memory_proposal(&edit.id, "human:hjx", "approved", Some(false))
            .await
            .unwrap();
        assert_eq!(
            applied.body, "前置条件通过后改写的正文",
            "[{name}] 相符即应用"
        );
        assert!(!applied.pinned, "[{name}] 目标仍未置顶");

        // 置顶目标：None = 不比对（人工批准的既有路径）→ 应用
        let mut v = nm("置顶之后的原始正文");
        v.pinned = Some(true);
        v.status = MemoryStatus::Active;
        let pinned = b.add_memory(&v).await.unwrap();
        let edit2 = b
            .propose_memory_edit(&pinned.id, &patch_of("置顶目标上的人工批准正文"))
            .await
            .unwrap();
        let applied = b
            .apply_memory_proposal(&edit2.id, "human:hjx", "approved", None)
            .await
            .unwrap();
        assert_eq!(
            applied.body, "置顶目标上的人工批准正文",
            "[{name}] None 不比对"
        );
        assert!(applied.pinned, "[{name}] 应用不动置顶位");

        // 置顶目标 × 期望未置顶（自动审的期望）→ Stale；× 期望已置顶 → 应用
        let dep = b
            .propose_memory_deprecation(&pinned.id, "内容过时")
            .await
            .unwrap();
        let err = b
            .apply_memory_proposal(&dep.id, "auto", "auto approved", Some(false))
            .await
            .expect_err("置顶目标 × 期望未置顶应拒");
        assert!(
            matches!(
                err.downcast_ref::<CoreError>(),
                Some(CoreError::Stale(_))
            ),
            "[{name}] 置顶目标 × 期望未置顶 → Stale：{err}"
        );
        let still = b.get_memory_quiet(&dep.id).await.unwrap().unwrap();
        assert_eq!(
            still.status,
            MemoryStatus::Pending,
            "[{name}] deprecate 提案仍 pending"
        );
        let applied = b
            .apply_memory_proposal(&dep.id, "auto", "auto approved", Some(true))
            .await
            .unwrap();
        assert_eq!(
            applied.status,
            MemoryStatus::Conflict,
            "[{name}] 期望相符即应用"
        );
        assert!(applied.pinned, "[{name}] 置顶位保留");
    }
}
```

- [ ] **Step 2：跑红**

```bash
pg_env
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-store --lib dual_tests::pinned::apply_precondition_checks_target_pinned 2>&1 | sed -E 's#(postgres(ql)?://)[^@ ]+@#\1***@#g' | tail -30
```

Expected: FAIL——编译错（`apply_memory_proposal` 多了一个参数 E0061；`CoreError` 在该测试文件里尚未导入 E0433）。

- [ ] **Step 3（锚点后插入）：`crates/lingtai-types/src/model.rs`——`CoreError` 加 `Stale`**

```text
    #[error("illegal transition: {0}")]
    IllegalTransition(String),
```

```rust
    /// 状态前置条件判负：调用方声明的「期望现值」在落库侧单事务内比对
    /// 不符（置顶位随确认态变更）——提案与目标都不动，调用方重读后重试。
    #[error("stale state: {0}")]
    Stale(String),
```

- [ ] **Step 4（锚点后插入）：`crates/lingtai-store/src/dual_tests/pinned.rs`——`CoreError` 导入**

```text
use lingtai_types::model::MemoryStatus;
```

```rust
use lingtai_types::model::CoreError;
```

（已核：`crates/lingtai-types/src/lib.rs` 只 `pub mod model;`、无顶层再导出——`lingtai_types::CoreError` 不存在；`dual_tests/memories.rs:6` 同路径先例。）

- [ ] **Step 5（脚本）：`apply_memory_proposal( … )` 全部出现位机械加参（32 处）**

脚本存 `/tmp/lt-n4-ctrl/add-param.js`，对「转发位」与「测试调用位」各跑一遍（测试位追加 `None`；签名位与转发位由前一遍处理）。

```js
// apply_memory_proposal( … ) 出现位的机械加参（括号配平，字符串字面量内的
// 括号与逗号不计，尾逗号不计）：签名位（闭合括号后是 `->`，含 `&self`
// 共 4 个参数）末参之后加形参；其余调用 / 转发位（3 个参数，或全路径
// 调用带 self 实参的 4 个）追加 mode 指定的第 4 参。已经带期望的调用
// （末参是 Some(..) / None / expected_target_pinned）原样跳过并计数；
// 其余参数数不符的出现位即报错退出。
const fs = require("node:fs");
const mode = process.argv[2]; // forward = 追加 expected_target_pinned；test = 追加 None
const files = process.argv.slice(3);
const NAME = "apply_memory_proposal(";
const total = { sig: 0, call: 0, done: 0 };
for (const f of files) {
  const s = fs.readFileSync(f, "utf8");
  const parts = [];
  let i = 0;
  const counts = { sig: 0, call: 0, done: 0 };
  for (;;) {
    const at = s.indexOf(NAME, i);
    if (at === -1) break;
    const open = at + NAME.length - 1;
    let depth = 0;
    let args = 0;
    let sep = open;
    let k = open;
    for (; k < s.length; k++) {
      const c = s[k];
      if (c === '"') {
        for (k++; k < s.length && s[k] !== '"'; k++) if (s[k] === "\\") k++;
        continue;
      }
      if (c === "(") depth++;
      else if (c === ")") {
        depth--;
        if (depth === 0) break;
      } else if (c === "," && depth === 1) {
        if (s.slice(sep + 1, k).trim() !== "") args++;
        sep = k;
      }
    }
    if (k < s.length && s.slice(sep + 1, k).trim() !== "") args++;
    let m = k + 1;
    while (m < s.length && /\s/.test(s[m])) m++;
    const isSig = s[m] === "-" && s[m + 1] === ">";
    const inner = s.slice(open + 1, k);
    const last = inner.split(",").pop().trim();
    const carries = !isSig && args === 4
      && (/^(Some\(|None$|expected_target_pinned$)/.test(last));
    if (k < s.length && carries) {
      counts.done += 1;
      parts.push(s.slice(i, k + 1));
      i = k + 1;
      continue;
    }
    const dup = inner.includes("expected_target_pinned");
    if (k >= s.length || dup || !(isSig ? args === 4 : args === 3 || args === 4)) {
      console.error(`✗ ${f} 偏移 ${at}：配平失败、已加过参，或${isSig ? "签名" : "调用"}位参数数 ${args} 不符`);
      process.exit(1);
    }
    let p = k - 1;
    while (/\s/.test(s[p])) p--;
    const trail = s[p] === ","; // 竖排签名的尾逗号
    const added = isSig
      ? "expected_target_pinned: Option<bool>"
      : mode === "test" ? "None" : "expected_target_pinned";
    counts[isSig ? "sig" : "call"] += 1;
    parts.push(s.slice(i, p + 1));
    parts.push(trail ? ` ${added}` : `, ${added}`);
    i = p + 1;
  }
  parts.push(s.slice(i));
  fs.writeFileSync(f, parts.join(""));
  console.log(`${f}: 签名 ${counts.sig} / 调用 ${counts.call} / 已带期望 ${counts.done}`);
  total.sig += counts.sig;
  total.call += counts.call;
  total.done += counts.done;
}
console.log(`合计：签名 ${total.sig} / 调用 ${total.call} / 已带期望 ${total.done}`);
```

```bash
W=/private/tmp/lt-n4-wt
S=/tmp/lt-n4-ctrl/add-param.js
node "$S" forward \
  "$W/crates/lingtai-store/src/backend/trait_def.rs" \
  "$W/crates/lingtai-store/src/sqlite/memories.rs" \
  "$W/crates/lingtai-store/src/pg/memories.rs" \
  "$W/crates/lingtai-store/src/sqlite/backend_bridge.rs" \
  "$W/crates/lingtai-store/src/pg/backend_bridge.rs" \
  "$W/crates/lingtai-store/src/views.rs" \
  "$W/crates/lingtai-graph/tests/graph_hits.rs" \
  "$W/crates/lingtai-memory/tests/hybrid.rs" \
  "$W/crates/lingtai-mcp/tests/direct.rs"
node "$S" test \
  "$W/crates/lingtai-memory/src/service.rs" \
  "$W/crates/lingtai-store/src/dual_tests/pinned.rs" \
  "$W/crates/lingtai-store/src/dual_tests/memories.rs" \
  "$W/crates/lingtai-store/src/sqlite/tests/handoffs_proposals.rs"
```

Expected: 第一遍 `合计：签名 9 / 调用 6 / 已带期望 0`（调用 = 桥 2、视图 1、测试桩 3 的转发），第二遍 `合计：签名 0 / 调用 17 / 已带期望 5`（调用 = 16 处测试调用 + `crates/lingtai-memory/src/service.rs:219` 的生产调用；已带期望 = Step 1 追加的用例里 5 处带第 4 参的调用，原样跳过）。生产调用本任务先补 `None`（任务 1 提交后全工作区可编译、行为逐位不变），Task 2 Step 7 换成期望。

- [ ] **Step 6（替换）：`crates/lingtai-store/src/backend/trait_def.rs`——契约 rustdoc 补前置条件一句**

```text
    /// → IllegalTransition；目标缺失 → NotFound）→ 目标 archived 守卫 →
    /// edit：快照 + 整体改写（sources 保目标自带，status 保持目标现状）/
    /// deprecate：快照 + 置 conflict → 提案行快照 + 归档（快照 reason =
    /// "proposal applied"）。返回**更新后的目标行**。
```

```rust
    /// → IllegalTransition；目标缺失 → NotFound）→ 目标 archived 守卫 →
    /// 置顶前置条件（`expected_target_pinned` 与目标现值不符 → Stale，
    /// 提案与目标都不动；条件同款下沉目标 UPDATE 的 WHERE——`None` 恒真）
    /// → edit：快照 + 整体改写（sources 保目标自带，status 保持目标
    /// 现状）/ deprecate：快照 + 置 conflict → 提案行快照 + 归档（快照
    /// reason = "proposal applied"）。返回**更新后的目标行**。
```

- [ ] **Step 7（替换）：`crates/lingtai-store/src/sqlite/memories.rs`——实现 rustdoc**

```text
    /// 批准 apply：单事务——提案 pending 校验 →
    /// 指针解析 kind/target → 目标 archived 守卫 → edit：快照 + 整体改写
    /// （sources 保目标自带，status 保持目标现状）/ deprecate：快照 + 置
    /// conflict → 提案行快照 + 归档（reason="proposal applied"）→ 提交前
    /// 统一重取目标行返回（两分支只落库，最简形态）。
```

```rust
    /// 批准 apply：单事务——提案 pending 校验 →
    /// 指针解析 kind/target → 目标 archived 守卫 → 置顶前置条件（期望态
    /// 不符即拒；同款条件下沉目标 UPDATE 的 WHERE）→ edit：快照 + 整体
    /// 改写（sources 保目标自带，status 保持目标现状）/ deprecate：快照 +
    /// 置 conflict → 提案行快照 + 归档（reason="proposal applied"）→ 提交
    /// 前统一重取目标行返回（两分支只落库，最简形态）。
```

- [ ] **Step 8（替换）：`crates/lingtai-store/src/sqlite/memories.rs`——archived 守卫之后加读后比对**

```text
                target.status.as_str()
            ))
            .into());
        }
        match kind {
```

```rust
                target.status.as_str()
            ))
            .into());
        }
        // 置顶前置条件（知情确认）：期望态与目标现值不符即拒——本读之后、
        // UPDATE 之前目标被并发改了置顶位的窗口，由 UPDATE WHERE 的同款
        // 条件关掉（0 行臂重读归因）
        if let Some(expected) = expected_target_pinned
            && target.pinned != expected
        {
            return Err(CoreError::Stale(stale_pinned_msg(&target_id, expected)).into());
        }
        match kind {
```

- [ ] **Step 9（替换）：`crates/lingtai-store/src/sqlite/memories.rs`——edit 分支的目标 UPDATE 带置顶条件**

```text
                let n = tx.execute(
                    "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, \
                     confidence = ?5, status = ?6, tags = ?7, sources = ?8, modified_at = ?9 \
                     WHERE id = ?10 AND NOT (status = 'archived' AND ?6 != 'archived')",
                    params![
                        proposal.type_.as_str(),
                        target.scope,
                        proposal.title,
                        proposal.body,
                        proposal.confidence,
                        target.status.as_str(),
                        serde_json::to_string(&proposal.tags)?,
                        serde_json::to_string(&target.sources)?,
                        now,
                        target_id
                    ],
                )?;
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id,
                        target.status.as_str(),
                    ))
                    .into());
                }
```

```rust
                let n = tx.execute(
                    "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, \
                     confidence = ?5, status = ?6, tags = ?7, sources = ?8, modified_at = ?9 \
                     WHERE id = ?10 AND NOT (status = 'archived' AND ?6 != 'archived') \
                     AND (?11 IS NULL OR pinned = ?11)",
                    params![
                        proposal.type_.as_str(),
                        target.scope,
                        proposal.title,
                        proposal.body,
                        proposal.confidence,
                        target.status.as_str(),
                        serde_json::to_string(&proposal.tags)?,
                        serde_json::to_string(&target.sources)?,
                        now,
                        target_id,
                        expected_target_pinned
                    ],
                )?;
                if n == 0 {
                    return Err(apply_update_rejected(
                        &tx,
                        &target_id,
                        target.status.as_str(),
                        expected_target_pinned,
                    )
                    .into());
                }
```

- [ ] **Step 10（替换）：`crates/lingtai-store/src/sqlite/memories.rs`——deprecate 分支的目标 UPDATE 带置顶条件**

```text
                let n = tx.execute(
                    "UPDATE memories SET status = 'conflict', modified_at = ?1 \
                     WHERE id = ?2 AND status != 'archived'",
                    params![now, target_id],
                )?;
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id, "conflict",
                    ))
                    .into());
                }
```

```rust
                let n = tx.execute(
                    "UPDATE memories SET status = 'conflict', modified_at = ?1 \
                     WHERE id = ?2 AND status != 'archived' AND (?3 IS NULL OR pinned = ?3)",
                    params![now, target_id, expected_target_pinned],
                )?;
                if n == 0 {
                    return Err(apply_update_rejected(
                        &tx,
                        &target_id,
                        "conflict",
                        expected_target_pinned,
                    )
                    .into());
                }
```

- [ ] **Step 11（锚点后插入）：`crates/lingtai-store/src/sqlite/memories.rs`——消息函数与 0 行臂归因**

```text
pub(crate) fn illegal_archived_msg(id: &str, target: &str) -> String {
    format!(
        "memory {id} is archived and cannot become {target}; \
         use rollback to a prior version instead"
    )
}
```

```rust

/// 置顶前置条件拒写消息（api 409 body 文案）：`expected` 是调用方声明的
/// 期望态。pub(crate)：pg 复用同一文案，保证跨后端 409 形状一致。
pub(crate) fn stale_pinned_msg(id: &str, expected: bool) -> String {
    let (actual, want) = if expected {
        ("not pinned", "pinned")
    } else {
        ("pinned", "unpinned")
    };
    format!("memory {id} is {actual}, expected {want}")
}

/// 目标 UPDATE 的 0 行臂归因：置顶前置条件判负（本事务读后目标被并发
/// 改了置顶位——重读现值）→ `Stale`；其余按 archived 守卫（与读后守卫
/// 同文案）。无期望时不重读。
pub(super) fn apply_update_rejected(
    tx: &rusqlite::Transaction<'_>,
    target_id: &str,
    target_status: &str,
    expected: Option<bool>,
) -> CoreError {
    if let Some(expected) = expected
        && let Ok(Some(cur)) = fetch_memory(tx, target_id)
        && cur.pinned != expected
    {
        return CoreError::Stale(stale_pinned_msg(target_id, expected));
    }
    CoreError::IllegalTransition(illegal_archived_msg(target_id, target_status))
}
```

- [ ] **Step 12（替换）：`crates/lingtai-store/src/sqlite/mod.rs`——再导出清单加 `stale_pinned_msg`**

```text
pub(crate) use memories::{
    SnapshotRow, illegal_archived_msg, memory_snapshot_json, parse_snapshot_full,
};
```

```rust
pub(crate) use memories::{
    SnapshotRow, illegal_archived_msg, memory_snapshot_json, parse_snapshot_full, stale_pinned_msg,
};
```

- [ ] **Step 13（替换）：`crates/lingtai-store/src/pg/mod.rs`——导入清单加 `stale_pinned_msg`**

```text
use crate::sqlite::{
    SnapshotRow, illegal_archived_msg, memory_snapshot_json, monotonic_event_ulid, new_ulid,
    parse_snapshot_full, seed_monotonic_event_ulid_db,
};
```

```rust
use crate::sqlite::{
    SnapshotRow, illegal_archived_msg, memory_snapshot_json, monotonic_event_ulid, new_ulid,
    parse_snapshot_full, seed_monotonic_event_ulid_db, stale_pinned_msg,
};
```

- [ ] **Step 14（替换）：`crates/lingtai-store/src/pg/memories.rs`——实现 rustdoc**

```text
    /// 批准 apply——SQLite 版逐步等价：单事务（提案
    /// pending 校验 → 指针解析 kind/target → 目标 archived 守卫 → edit：
    /// 快照 + 整体改写（sources 保目标自带，status 保持目标现状）/
    /// deprecate：快照 + 置 conflict → 提案行快照 + 归档（reason =
    /// "proposal applied"）→ 提交前统一重取目标行返回）。
```

```rust
    /// 批准 apply——SQLite 版逐步等价：单事务（提案
    /// pending 校验 → 指针解析 kind/target → 目标 archived 守卫 → 置顶
    /// 前置条件（期望态不符即拒；同款条件下沉目标 UPDATE 的 WHERE）→
    /// edit：快照 + 整体改写（sources 保目标自带，status 保持目标现状）/
    /// deprecate：快照 + 置 conflict → 提案行快照 + 归档（reason =
    /// "proposal applied"）→ 提交前统一重取目标行返回）。
```

- [ ] **Step 15（替换）：`crates/lingtai-store/src/pg/memories.rs`——archived 守卫之后加读后比对**

```text
                target.status.as_str()
            ))
            .into());
        }
        match kind {
```

```rust
                target.status.as_str()
            ))
            .into());
        }
        // 置顶前置条件（知情确认）：期望态与目标现值不符即拒——本读之后、
        // UPDATE 之前目标被并发改了置顶位的窗口，由 UPDATE WHERE 的同款
        // 条件关掉（0 行臂重读归因）
        if let Some(expected) = expected_target_pinned
            && target.pinned != expected
        {
            return Err(CoreError::Stale(stale_pinned_msg(&target_id, expected)).into());
        }
        match kind {
```

- [ ] **Step 16（替换）：`crates/lingtai-store/src/pg/memories.rs`——edit 分支的目标 UPDATE 带置顶条件**

```text
                let n = sqlx::query(
                    "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
                     confidence = $5, status = $6, tags = $7, sources = $8, modified_at = $9 \
                     WHERE id = $10 AND NOT (status = 'archived' AND $6::text != 'archived')",
                )
                .bind(proposal.type_.as_str())
                .bind(&target.scope)
                .bind(&proposal.title)
                .bind(&proposal.body)
                .bind(proposal.confidence)
                .bind(target.status.as_str())
                .bind(Json(proposal.tags.clone()))
                .bind(Json(target.sources.clone()))
                .bind(now)
                .bind(&target_id)
                .execute(&mut *tx)
                .await
                .context("guarded apply edit")?
                .rows_affected();
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id,
                        target.status.as_str(),
                    ))
                    .into());
                }
```

```rust
                let n = sqlx::query(
                    "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
                     confidence = $5, status = $6, tags = $7, sources = $8, modified_at = $9 \
                     WHERE id = $10 AND NOT (status = 'archived' AND $6::text != 'archived') \
                     AND ($11::boolean IS NULL OR pinned = $11)",
                )
                .bind(proposal.type_.as_str())
                .bind(&target.scope)
                .bind(&proposal.title)
                .bind(&proposal.body)
                .bind(proposal.confidence)
                .bind(target.status.as_str())
                .bind(Json(proposal.tags.clone()))
                .bind(Json(target.sources.clone()))
                .bind(now)
                .bind(&target_id)
                .bind(expected_target_pinned)
                .execute(&mut *tx)
                .await
                .context("guarded apply edit")?
                .rows_affected();
                if n == 0 {
                    return Err(apply_update_rejected(
                        &mut tx,
                        &target_id,
                        target.status.as_str(),
                        expected_target_pinned,
                    )
                    .await
                    .into());
                }
```

- [ ] **Step 17（替换）：`crates/lingtai-store/src/pg/memories.rs`——deprecate 分支的目标 UPDATE 带置顶条件**

```text
                let n = sqlx::query(
                    "UPDATE memories SET status = 'conflict', modified_at = $1 \
                     WHERE id = $2 AND status != 'archived'",
                )
                .bind(now)
                .bind(&target_id)
                .execute(&mut *tx)
                .await
                .context("guarded apply deprecate")?
                .rows_affected();
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id, "conflict",
                    ))
                    .into());
                }
```

```rust
                let n = sqlx::query(
                    "UPDATE memories SET status = 'conflict', modified_at = $1 \
                     WHERE id = $2 AND status != 'archived' \
                     AND ($3::boolean IS NULL OR pinned = $3)",
                )
                .bind(now)
                .bind(&target_id)
                .bind(expected_target_pinned)
                .execute(&mut *tx)
                .await
                .context("guarded apply deprecate")?
                .rows_affected();
                if n == 0 {
                    return Err(apply_update_rejected(
                        &mut tx,
                        &target_id,
                        "conflict",
                        expected_target_pinned,
                    )
                    .await
                    .into());
                }
```

- [ ] **Step 18（替换）：`crates/lingtai-store/src/pg/memories.rs`——0 行臂归因（async；放在 `impl` 块外的自由函数区、`fetch_memory_tx` 之前）**

```text
/// 事务内按 id 读取记忆行；不存在返回 None（提案族复用）。
pub(super) async fn fetch_memory_tx(
```

```rust
/// 目标 UPDATE 的 0 行臂归因：置顶前置条件判负（READ COMMITTED 下本
/// 事务读后、UPDATE 前目标被并发改了置顶位——UPDATE 等对方提交后在新
/// 版本上重评估 WHERE 落 0 行，重读拿到新值）→ `Stale`；其余按 archived 守卫。
pub(super) async fn apply_update_rejected(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    target_id: &str,
    target_status: &str,
    expected: Option<bool>,
) -> CoreError {
    if let Some(expected) = expected
        && let Ok(Some(cur)) = fetch_memory_tx(tx, target_id).await
        && cur.pinned != expected
    {
        return CoreError::Stale(stale_pinned_msg(target_id, expected));
    }
    CoreError::IllegalTransition(illegal_archived_msg(target_id, target_status))
}

/// 事务内按 id 读取记忆行；不存在返回 None（提案族复用）。
pub(super) async fn fetch_memory_tx(
```

- [ ] **Step 19：格式化与编译兜底**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo fmt --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --all
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo clippy --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --workspace --all-targets -- -D warnings 2>&1 | tail -15
```

Expected: clippy 无告警（`cargo build --workspace --all-targets` 的编译面被 clippy `--all-targets` 覆盖——桩 / 调用位漏改或 `CoreError` 穷尽匹配漏臂在此暴露）。`git diff --stat` 只含本任务清单内的文件。

- [ ] **Step 20：跑绿**

```bash
pg_env
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-store 2>&1 | sed -E 's#(postgres(ql)?://)[^@ ]+@#\1***@#g' | grep -E "^test result|FAILED|panicked|skip-warn" | head -30
```

Expected: 全部目标 `test result: OK`、0 failed；`dual_tests::pinned::apply_precondition_checks_target_pinned ... ok`（两臂都跑，无 skip-warn）；既有 `pinned_survives_proposal_apply` 与 `dual_tests::memories` 的 apply 用例照绿（`None` 零漂移）。

- [ ] **Step 21：提交**

```bash
git -C /private/tmp/lt-n4-wt add crates/lingtai-types/src/model.rs crates/lingtai-store crates/lingtai-graph/tests/graph_hits.rs crates/lingtai-memory crates/lingtai-mcp/tests/direct.rs
git -C /private/tmp/lt-n4-wt commit -m "feat(store): 批准提案的置顶前置条件——apply_memory_proposal 加第 4 参 expected_target_pinned（None 不比对；Some 与目标现值不符 → CoreError::Stale），两后端读后比对 + 条件下沉目标 UPDATE 的 WHERE + 0 行臂重读归因；既有调用位机械补 None（服务层生产调用由任务 2 换成期望）；双后端矩阵用例（批 N 四级 任务 1）"
git -C /private/tmp/lt-n4-wt log --oneline -2 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

Expected: 分支 `pinned-apply-precondition` 上一笔新提交，status 干净。

---

### Task 2: 记忆服务知情确认形态 + 自动审带期望 + 记忆层用例两条

**Files:**
- Test: `crates/lingtai-memory/tests/proposals.rs:693-719`（`pin` 抽出 `pinned_new`）与文末追加
- Modify: `crates/lingtai-memory/src/service.rs:190-205`（`set_status` 拆出 `set_status_with_expectation`）、`:226-228`（审计位注释）、`:219`（apply 调用带期望）、`:254` 前（`Invalid` 臂）
- Modify: `crates/lingtai-memory/src/facade.rs:242-250`（门面新方法）、`:316-318`（`review_proposal` rustdoc）、`:368-371`（自动审调用）

**Interfaces:**
- Consumes: Task 1 的 `StoreBackend::apply_memory_proposal(…, expected_target_pinned: Option<bool>)` 与 `CoreError::Stale`。
- Produces: `MemoryService::set_status_with_expectation(&self, id: &str, status: MemoryStatus, actor: &str, reason: &str, expected_target_pinned: Option<bool>) -> anyhow::Result<Memory>`；门面 `Lingtai::set_status_with_expectation`（同签名）。`Lingtai::set_status` 签名与行为不变。

- [ ] **Step 1（替换）：`crates/lingtai-memory/tests/proposals.rs`——`pin` 抽出 `pinned_new`（判定器桩共用）**

```text
/// 把一条已有记忆置顶：照旧行重建待写入形态，只把置顶位置真。
async fn pin(lt: &Lingtai, m: &Memory) {
    lt.update(
        &m.id,
        &NewMemory {
            type_: m.type_.clone(),
            scope: m.scope.clone(),
            title: m.title.clone(),
            body: m.body.clone(),
            confidence: m.confidence,
            status: m.status.clone(),
            tags: m.tags.clone(),
            sources: m.sources.clone(),
            expires_at: m.expires_at.clone(),
            trigger_at: m.trigger_at.clone(),
            fired_at: m.fired_at.clone(),
            occurred_at: Some(m.occurred_at.clone()),
            pinned: Some(true),
        },
        "human:hjx",
        "pin",
    )
    .await
    .unwrap();
}
```

```rust
/// 把一条已有记忆重建成「只把置顶位置真」的待写入形态（`pin` 与判定器
/// 桩共用）。
fn pinned_new(m: &Memory) -> NewMemory {
    NewMemory {
        type_: m.type_.clone(),
        scope: m.scope.clone(),
        title: m.title.clone(),
        body: m.body.clone(),
        confidence: m.confidence,
        status: m.status.clone(),
        tags: m.tags.clone(),
        sources: m.sources.clone(),
        expires_at: m.expires_at.clone(),
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
        occurred_at: Some(m.occurred_at.clone()),
        pinned: Some(true),
    }
}

/// 把一条已有记忆置顶：照旧行重建待写入形态，只把置顶位置真。
async fn pin(lt: &Lingtai, m: &Memory) {
    lt.update(&m.id, &pinned_new(m), "human:hjx", "pin")
        .await
        .unwrap();
}
```

- [ ] **Step 2（文末追加）：`crates/lingtai-memory/tests/proposals.rs`——判定器桩 + 自动审窗口用例**

```rust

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

/// 自动审的窄窗口：域门槛在判定前判过（目标当时未置顶）、判定过阈值，
/// 但判定器调用期间目标被人工置顶——应用带「期望目标未置顶」的前置
/// 条件 → 拒并留 pending（目标不被自动改写、无 applied 事件）。
#[tokio::test]
async fn reviewed_edit_stays_pending_when_target_pinned_during_judge() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    lt.set_proposal_gate(Some(ProposalGate {
        policy: review_policy(0.8),
        judge: Some(std::sync::Arc::new(PinningJudge {
            store: std::sync::Arc::clone(&lt.store),
            target_id: t.id.clone(),
        })),
    }));
    let out = lt
        .propose_edit_reviewed(
            &t.id,
            &patch("判定期间目标被置顶的提案正文，长度足够通过校验"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt, &out, &t, "lt:edit:").await;
    let fresh = lt.get(&t.id).await.unwrap().unwrap();
    assert!(fresh.pinned, "判定期间的人工置顶生效");

    // 正向对照：同一判定分、目标未被置顶 → 自动应用（留 pending 的因是
    // 窗口内置顶，不是桩或阈值）
    let t2 = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let out = lt
        .propose_edit_reviewed(
            &t2.id,
            &patch("目标未被置顶时自动应用的提案正文，长度足够通过校验"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();
    assert_eq!(out.id, t2.id, "未置顶 → 自动应用，返回目标行");
}
```

- [ ] **Step 3：跑红（行为红）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals reviewed_edit_stays_pending_when_target_pinned_during_judge 2>&1 | tail -25
```

Expected: FAIL——运行期红在 `assert_pending` 的第一条：`返回提案行而非目标行`（自动审照常把置顶目标上的提案应用了；Task 1 的存储前置条件已就位，但自动审还没带期望）。

- [ ] **Step 4（文末追加）：`crates/lingtai-memory/tests/proposals.rs`——门面知情确认形态用例**

```rust

/// 知情确认形态的批准：期望与目标置顶态不符 → `Stale`，提案留 pending、
/// 目标与事件零副作用；相符即应用；期望只对「批准在途提案」有对象——
/// 普通行带期望 → `Invalid`（不静默忽略），行不动。
#[tokio::test]
async fn set_status_with_expectation_guards_target_pinned() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let p = lt
        .propose_edit(
            &t.id,
            &patch("知情确认之后生效的提案十个字"),
            "agent",
            "via REST",
        )
        .await
        .unwrap();

    // 未置顶目标 × 期望已置顶 → Stale，留 pending
    let err = lt
        .set_status_with_expectation(
            &p.id,
            MemoryStatus::Active,
            "human:rev",
            "ui: 批准",
            Some(true),
        )
        .await
        .expect_err("期望不符应拒");
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))),
        "期望不符 → Stale：{err}"
    );
    assert_pending(&lt, &p, &t, "lt:edit:").await;

    // 相符 → 应用（返回目标行），applied 事件恰一条
    let out = lt
        .set_status_with_expectation(
            &p.id,
            MemoryStatus::Active,
            "human:rev",
            "ui: 批准",
            Some(false),
        )
        .await
        .unwrap();
    assert_eq!(out.id, t.id, "相符即应用，返回目标行");
    assert_eq!(out.body, "知情确认之后生效的提案十个字");
    assert_eq!(events(&lt, "memory.edit_applied").await.len(), 1);

    // 期望只对批准在途提案有对象：普通行带期望 → Invalid、行不动
    let plain = lt
        .add(NewMemory {
            status: MemoryStatus::Pending,
            ..default_episodic("personal:u1")
        })
        .await
        .unwrap();
    let err = lt
        .set_status_with_expectation(
            &plain.id,
            MemoryStatus::Active,
            "human:r",
            "ui: 批准",
            Some(false),
        )
        .await
        .expect_err("普通行带期望应拒");
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "普通行带期望 → Invalid：{err}"
    );
    assert_eq!(
        lt.get(&plain.id).await.unwrap().unwrap().status,
        MemoryStatus::Pending,
        "普通行不动"
    );
}
```

- [ ] **Step 5：跑红（编译红）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals set_status_with_expectation_guards_target_pinned 2>&1 | grep -E "^error|E0599|no method" | head -8
```

Expected: FAIL——编译错 E0599（`Lingtai` 上没有 `set_status_with_expectation`）。

- [ ] **Step 6（替换）：`crates/lingtai-memory/src/service.rs`——`set_status` 转调新方法**

```text
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        // 提案批准流单点：pending 提案行 × target=Active → 单事务 apply
        // （返回目标行）；其余转换走既有路径。
        if status == MemoryStatus::Active
```

```rust
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        self.set_status_with_expectation(id, status, actor, reason, None)
            .await
    }

    /// [`Self::set_status`] 的知情确认形态：批准在途提案时带「期望目标
    /// 置顶态」——apply 事务内不符答 `Stale`（REST 409），提案与目标都
    /// 不动。期望只对批准在途提案有对象：其余路径带期望 → `Invalid`。
    pub async fn set_status_with_expectation(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
    ) -> Result<Memory> {
        // 提案批准流单点：pending 提案行 × target=Active → 单事务 apply
        // （返回目标行）；其余转换走既有路径。
        if status == MemoryStatus::Active
```

- [ ] **Step 7（替换）：`crates/lingtai-memory/src/service.rs`——apply 调用带期望（任务 1 机械补的 `None` 换掉）**

```text
                .apply_memory_proposal(id, actor, apply_reason, None)
```

```rust
                .apply_memory_proposal(id, actor, apply_reason, expected_target_pinned)
```

- [ ] **Step 8（替换）：`crates/lingtai-memory/src/service.rs`——审计位注释收窄**

```text
                // `target_pinned`：应用时目标已置顶。置顶门只在自动审的判定
                // 时刻生效，实践中 true 都来自人工批准——以 actor 判别
```

```rust
                // `target_pinned`：应用时目标已置顶。自动审的应用带「期望
                // 未置顶」的前置条件，true 恒来自人工批准——以 actor 判别
```

- [ ] **Step 9（替换）：`crates/lingtai-memory/src/service.rs`——通用路径前加 `Invalid` 臂**

```text
            self.hooks.sync_index(&mem);
            return Ok(mem);
        }
        let mem = self
            .store
            .memories()
            .set_status(id, status, actor, reason)
            .await?;
```

```rust
            self.hooks.sync_index(&mem);
            return Ok(mem);
        }
        // 期望只对批准在途提案有对象：落到通用路径还带期望 = 调用方误用
        // ——拒而不静默忽略（忽略会让调用方以为前置条件生效了）
        if expected_target_pinned.is_some() {
            return Err(CoreError::Invalid(
                "expected_target_pinned applies only to approving a pending proposal".into(),
            )
            .into());
        }
        let mem = self
            .store
            .memories()
            .set_status(id, status, actor, reason)
            .await?;
```

- [ ] **Step 10（锚点后插入）：`crates/lingtai-memory/src/facade.rs`——门面转发方法**

```text
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        self.mem_svc().set_status(id, status, actor, reason).await
    }
```

```rust

    /// [`Self::set_status`] 的知情确认形态：带期望目标置顶态批准在途提案
    /// （apply 事务内不符 → `CoreError::Stale`，REST 409）。
    pub async fn set_status_with_expectation(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
    ) -> Result<Memory> {
        self.mem_svc()
            .set_status_with_expectation(id, status, actor, reason, expected_target_pinned)
            .await
    }
```

- [ ] **Step 11（替换）：`crates/lingtai-memory/src/facade.rs`——`review_proposal` rustdoc**

```text
    /// 提案自动审：按指针取目标行判域门槛 → edit 判编辑后内容、deprecate
    /// 不判 → 达标即经 [`Self::set_status`] 应用（actor "auto"）；任一步
    /// 不达标或应用失败返回 None（提案留 pending）。
```

```rust
    /// 提案自动审：按指针取目标行判域门槛 → edit 判编辑后内容、deprecate
    /// 不判 → 达标即带「期望目标未置顶」应用（actor "auto"）；任一步不
    /// 达标、前置条件判负或应用失败返回 None（提案留 pending）。
```

- [ ] **Step 12（替换）：`crates/lingtai-memory/src/facade.rs`——自动审带期望**

```text
        match self
            .set_status(&proposal.id, MemoryStatus::Active, "auto", &reason)
            .await
```

```rust
        // 应用带「期望目标未置顶」：域门槛在判定前判过，判定器调用期间
        // 目标被人工置顶 → Stale → 落下方 Err 臂留 pending
        match self
            .set_status_with_expectation(
                &proposal.id,
                MemoryStatus::Active,
                "auto",
                &reason,
                Some(false),
            )
            .await
```

- [ ] **Step 13：格式化与 lint**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo fmt --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --all
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo clippy --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --workspace --all-targets -- -D warnings 2>&1 | tail -15
```

Expected: clippy 无告警。

- [ ] **Step 14：跑绿**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals 2>&1 | tail -12
```

Expected: `test result: ok`，两条新用例 `... ok`；既有 `reviewed_edit_on_pinned_target_stays_pending`、`applied_events_carry_target_pinned`、`set_status_routes_proposal_approval` 照绿。

- [ ] **Step 15：提交**

```bash
git -C /private/tmp/lt-n4-wt add crates/lingtai-memory
git -C /private/tmp/lt-n4-wt commit -m "feat(memory): 批准提案的知情确认形态——set_status_with_expectation（期望只对批准在途提案有对象，其余路径带期望 → Invalid；set_status 转调 None），自动审的应用带期望目标未置顶（关掉判定到应用的窄窗口）；门面三态用例与自动审窗口用例（批 N 四级 任务 2）"
git -C /private/tmp/lt-n4-wt log --oneline -2 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

Expected: 分支上一笔新提交，status 干净。

---

### Task 3: REST 请求键 + 409 映射 + 服务端用例

**Files:**
- Test: `crates/lingtai-server/tests/proposals.rs`（文末追加）
- Modify: `crates/lingtai-server/src/api/mod.rs:360-361`（`error_response` rustdoc）、`:384-385`（映射臂）
- Modify: `crates/lingtai-server/src/api/memories.rs:436-441`（`SetStatusRequest`）、`:545`（handler 调用）

**Interfaces:**
- Consumes: Task 2 的 `Lingtai::set_status_with_expectation(id, status, actor, reason, expected_target_pinned: Option<bool>) -> anyhow::Result<Memory>`；Task 1 的 `CoreError::Stale`。
- Produces: `POST /api/memories/{id}/status` 请求体多一个 additive 键 `expected_target_pinned?: bool`；不符答 `409 {"error": "stale state: memory <id> is pinned, expected unpinned"}`（或对偶文案）。

- [ ] **Step 1（文末追加）：`crates/lingtai-server/tests/proposals.rs`——409 用例**

```rust

/// 批 N 四级：status 请求体带 `expected_target_pinned`（知情确认的前置
/// 条件）——apply 事务内与目标置顶态不符 → 409（提案留 pending、目标不
/// 动、无 applied 事件）；相符 → 200 应用；不带键在置顶目标上照常应用
/// （人工越过置顶保护的既有路径不变）。
#[tokio::test]
async fn status_expected_target_pinned_answers_409_on_mismatch() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "前置条件验证的原始正文内容，长度足够通过校验").await;
    let resp = propose_edit(&app, &t, "前置条件验证的提案修改内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let p = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 目标已置顶，请求声明「确认时看到的是未置顶」→ 409
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p}/status"),
        r#"{"status":"active","expected_target_pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "期望不符 → 409");
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("expected unpinned"),
        "409 文案点明期望：{v}"
    );

    // 零副作用：提案仍 pending、目标正文未改写、无 applied 事件
    let row = lt
        .store
        .get_memory_quiet(&p)
        .await
        .unwrap()
        .expect("提案行在场");
    assert_eq!(
        row.status,
        lingtai_types::model::MemoryStatus::Pending,
        "提案留 pending"
    );
    let row = lt
        .store
        .get_memory_quiet(&t)
        .await
        .unwrap()
        .expect("目标行在场");
    assert_eq!(
        row.body, "前置条件验证的原始正文内容，长度足够通过校验",
        "目标未被改写"
    );
    assert!(row.pinned, "置顶位不动");
    let applied = lt
        .store
        .list_events_by_kind("memory.edit_applied", 10)
        .await
        .unwrap();
    assert!(applied.is_empty(), "无 applied 事件");

    // 相符（重读后确认框转 danger → 带期望已置顶）→ 200 应用、置顶位保留
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p}/status"),
        r#"{"status":"active","expected_target_pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "期望相符 → 200");
    let v = json_body(resp).await;
    assert_eq!(v["id"], t.as_str(), "返回目标行");
    assert_eq!(
        v["body"], "前置条件验证的提案修改内容，长度足够通过校验",
        "已改写"
    );
    assert_eq!(v["pinned"], true, "置顶位保留");

    // 不带键在置顶目标上照常应用（人工越过置顶保护的既有路径）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &deprecate_uri(&t),
        r#"{"reason":"内容过时应废弃"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "弃用提案落库 → 200");
    let d = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{d}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "不带键照常应用 → 200");
    let v = json_body(resp).await;
    assert_eq!(v["status"], "conflict", "弃用已应用");
    assert_eq!(v["pinned"], true, "置顶位保留");
}
```

- [ ] **Step 2：跑红（行为红）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-server --test proposals status_expected_target_pinned_answers_409_on_mismatch 2>&1 | tail -25
```

Expected: FAIL——第一条 `assert_eq!(resp.status(), StatusCode::CONFLICT, "期望不符 → 409")` 红（left 200：请求体的未知键被忽略、不带期望照常应用）。

- [ ] **Step 3（替换）：`crates/lingtai-server/src/api/mod.rs`——`error_response` rustdoc**

```text
/// anyhow 错误 → (状态码, JSON body)。UI 复用同一映射。
/// - `CoreError::Invalid`（调用方输入问题）→ 400，`NotFound` → 404；
```

```rust
/// anyhow 错误 → (状态码, JSON body)。UI 复用同一映射。
/// - `CoreError::Invalid`（调用方输入问题）→ 400，`NotFound` → 404，`Stale`（状态前置条件判负）→ 409；
```

- [ ] **Step 4（锚点后插入）：`crates/lingtai-server/src/api/mod.rs`——`Stale` → 409**

```text
        Some(CoreError::IllegalTransition(m)) => (StatusCode::UNPROCESSABLE_ENTITY, m.clone()),
```

```rust
        // 状态前置条件判负（知情确认：期望的目标置顶态已不符）→ 重读后重试
        Some(CoreError::Stale(m)) => (StatusCode::CONFLICT, m.clone()),
```

- [ ] **Step 5（替换）：`crates/lingtai-server/src/api/memories.rs`——`SetStatusRequest` 加键**

```text
/// CoreError::IllegalTransition → 422；缺 id → NotFound → 404。
#[derive(Deserialize)]
pub(super) struct SetStatusRequest {
    status: String,
    #[serde(default)]
    reason: Option<String>,
}
```

```rust
/// CoreError::IllegalTransition → 422；缺 id → NotFound → 404。可选键
/// `expected_target_pinned`（知情确认的前置条件）：批准在途提案时带上
/// 确认时看到的目标置顶态，apply 事务内不符 → CoreError::Stale → 409。
#[derive(Deserialize)]
pub(super) struct SetStatusRequest {
    status: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    expected_target_pinned: Option<bool>,
}
```

- [ ] **Step 6（替换）：`crates/lingtai-server/src/api/memories.rs`——handler 改调知情确认形态**

```text
    let res = lt.set_status(&id, target, &actor, &reason).await;
```

```rust
    let res = lt
        .set_status_with_expectation(&id, target, &actor, &reason, req.expected_target_pinned)
        .await;
```

- [ ] **Step 7：格式化与 lint**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo fmt --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --all
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo clippy --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --workspace --all-targets -- -D warnings 2>&1 | tail -15
```

Expected: clippy 无告警。

- [ ] **Step 8：跑绿**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-server --test proposals 2>&1 | tail -12
```

Expected: `test result: ok`；新用例 `... ok`；既有 `edit_proposal_approval_rest_applies_to_target`、`batch_status`（另一个测试目标，全量门覆盖）零回归。

- [ ] **Step 9：提交**

```bash
git -C /private/tmp/lt-n4-wt add crates/lingtai-server
git -C /private/tmp/lt-n4-wt commit -m "feat(server): status 请求体加可选键 expected_target_pinned（批准在途提案的知情确认前置条件，apply 事务内不符 → CoreError::Stale → 409；不带键逐位同现状）；REST 三态用例（批 N 四级 任务 3）"
git -C /private/tmp/lt-n4-wt log --oneline -2 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

Expected: 分支上一笔新提交，status 干净。

---

### Task 4: 详情页带前置条件 + 409 提示重读 + i18n 键 + 浏览器级 8d

**Files:**
- Test: `scripts/ui-verify/suite-pages.cjs:522-526`（8b' 的 check 之后插 8d）
- Modify: `crates/lingtai-server/static/js/memory-detail.js:344-352`
- Modify: `crates/lingtai-server/static/js/i18n.js:368`（zh）、`:1381`（en）

**Interfaces:**
- Consumes: Task 3 的 REST 键与 409；详情页既有的 `isLiveProposal(state.m)`、`state.m.proposal_target_pinned`（批 N 二级 / 三级）、`reload()`、`message(msg, ok)`。
- Produces: 批准在途提案的请求体 `{ status, expected_target_pinned }`；i18n 键 `mem.st.stale`。

- [ ] **Step 1（锚点后插入）：`scripts/ui-verify/suite-pages.cjs`——8d「重取到确认之间目标被置顶」**

```text
    check("置顶：页面加载后目标取消置顶 → 弹框前重取，文案回落、danger 解除",
      !unpinned.text.includes("已置顶") && unpinned.danger === false, JSON.stringify(unpinned));
```

```js

    // 8d) 知情确认的前置条件：弹框前重取说「未置顶」，但重取到确认之间目标被
    // 置顶——批准请求带上确认框据以渲染的置顶态，服务端判不符答 409（提案
    // 不应用），页面提示状态已变并重读本行（tag 与下一次确认文案跟上）。
    // 造法：扣住弹框前那次重取——先按真实数据取回（此时目标未置顶），在
    // 响应抵达页面之前把目标置顶；之后放行（重读那次直接走）
    const targetBefore = (await api(`/api/memories/${tTarget2}`)).json.body;
    let raceArmed = true;
    await page.route(`**/api/memories/${pr2.json.id}`, async (route) => {
      if (!raceArmed || route.request().method() !== "GET") { await route.continue(); return; }
      raceArmed = false;
      const resp = await route.fetch();
      await patchPin(tTarget2, true);
      await route.fulfill({ response: resp });
    });
    let stalePost = null;
    let staleStatus = 0;
    const selfGets8d = [];
    const onStale = async (resp) => {
      if (resp.request().method() !== "POST" || !/\/status$/.test(resp.url())) return;
      stalePost = resp.request().postData();
      staleStatus = resp.status();
    };
    const onSelf = (req) => {
      if (req.method() === "GET" && req.url().endsWith(`/api/memories/${pr2.json.id}`)) selfGets8d.push(req.url());
    };
    page.on("response", onStale);
    page.on("request", onSelf);
    await page.click("#btn-approve");
    await page.waitForSelector("#lt-confirm[open]");
    const raced = {
      text: await page.textContent("#lt-confirm .lt-confirm-text"),
      danger: await page.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger")),
    };
    // 8d 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤
    //（suite-console 负向用例同款；守卫按 pathname 全局判）
    const statusPath8d = `/api/memories/${pr2.json.id}/status`;
    allow4xx.add(statusPath8d);
    await page.click("#lt-confirm [data-ok]");
    // 软等待：红阶段（请求不带键 → 200 照常应用）没有 err 轻提示、tag 也不
    // 跟上——让四条 check 清晰地红，而不是以超时中止套件
    await page.waitForSelector("#lt-message .item.err", { timeout: 15000 }).catch(() => null);
    const staleTip = await page.textContent("#lt-message .item.err", { timeout: 2000 }).catch(() => "");
    await page.waitForFunction(() =>
      [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")]
        .some((s) => s.textContent.includes("目标已置顶")), null, { timeout: 15000 }).catch(() => null);
    page.off("response", onStale);
    page.off("request", onSelf);
    await page.unroute(`**/api/memories/${pr2.json.id}`);
    allow4xx.delete(statusPath8d);
    check("置顶：重取到确认之间目标被置顶 → 确认框未点明置顶，批准请求带确认时看到的置顶态、服务端答 409",
      !raced.text.includes("已置顶") && raced.danger === false
        && staleStatus === 409 && JSON.parse(stalePost ?? "{}").expected_target_pinned === false,
      JSON.stringify({ staleStatus, stalePost, raced }));
    check("置顶：409 → 页面提示置顶状态已变（提案未应用）",
      /置顶状态已变化/.test(staleTip ?? ""), String(staleTip));
    check("置顶：409 → 重读本行（弹框前重取 + 重读两次）",
      selfGets8d.length === 2, JSON.stringify(selfGets8d));
    const afterRow = await api(`/api/memories/${pr2.json.id}`);
    const afterTarget = await api(`/api/memories/${tTarget2}`);
    check("置顶：409 后提案仍在途、目标正文未被改写、置顶位在",
      afterRow.json.status === "pending" && afterTarget.json.body === targetBefore
        && afterTarget.json.pinned === true,
      JSON.stringify({ status: afterRow.json.status, body: afterTarget.json.body }));
    // 恢复 8c 的前提（目标未置顶；页面上的置顶位由 8c 扣住的那次重取刷新）
    await patchPin(tTarget2, false);
```

- [ ] **Step 2：跑红（浏览器级，源码树形态）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo build --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --bin lingtai 2>&1 | tail -3
/private/tmp/lt-n4-wt/scripts/ui-verify.sh --suite pages --form dev --bin /private/tmp/lt-n4-target/debug/lingtai > /tmp/lt-n4-ctrl/t4-red.log 2>&1; echo "rc=$?"
grep -n "置顶：重取到确认\|置顶：409\|PASS\|FAIL" /tmp/lt-n4-ctrl/t4-red.log | cut -c1-220 | tail -12
```

Expected: 退出码 1；8d 四条里三条 FAIL（第一条 `staleStatus: 200`、第二条 `staleTip` 空、第四条 `status: "archived"`），第三条（本行 GET 次数）在红阶段恰好也是 2——它咬的是「409 后不重读」的变异，不是红阶段。整条命令后台跑、串行（不与别的 ui-verify 并行）。

- [ ] **Step 3（替换）：`crates/lingtai-server/static/js/memory-detail.js`——批准请求带前置条件、409 提示重读**

```text
  if (!(await confirmAction(conf))) return;
  await guard(async () => {
    await api(`/api/memories/${encodeURIComponent(id)}/status`, {
      method: "POST", body: JSON.stringify({ status }),
    });
    message(status === "active" ? t("mem.st.done.active") : t("mem.st.done.archived"));
    await reload();
  });
```

```js
  if (!(await confirmAction(conf))) return;
  // 知情确认的前置条件：批准在途提案时带上确认框据以渲染的目标置顶态
  //（键缺席按未置顶——目标实为置顶则 409，重读后下一次确认必带 danger）
  const expected = status === "active" && isLiveProposal(state.m)
    ? { expected_target_pinned: state.m.proposal_target_pinned === true }
    : {};
  await guard(async () => {
    try {
      await api(`/api/memories/${encodeURIComponent(id)}/status`, {
        method: "POST", body: JSON.stringify({ status, ...expected }),
      });
    } catch (e) {
      // 409 = 目标置顶态与确认时看到的不符：提示并重读本行（tag 与下一次
      // 确认文案跟上），由用户重新裁决；其余错误照常上错误横幅
      if (e.status !== 409) throw e;
      message(t("mem.st.stale"), false);
      await reload();
      return;
    }
    message(status === "active" ? t("mem.st.done.active") : t("mem.st.done.archived"));
    await reload();
  });
```

- [ ] **Step 4（锚点后插入）：`crates/lingtai-server/static/js/i18n.js`——zh 表**

```text
    "mem.st.done.archived": "已禁用",
```

```js
    "mem.st.stale": "目标的置顶状态已变化，提案未应用。请核对后重新确认。",
```

- [ ] **Step 5（锚点后插入）：`crates/lingtai-server/static/js/i18n.js`——en 表**

```text
    "mem.st.done.archived": "Disabled",
```

```js
    "mem.st.stale": "The target's pinned state has changed; the proposal was not applied. Review it and confirm again.",
```

- [ ] **Step 6：语法门与键集守卫**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-server --test static_ui i18n_js 2>&1 | tail -12
```

Expected: `i18n_js_dict_keys_parity` / `i18n_js_dict_keys_unique` / `i18n_js_keys_bidirectional_guard` / `i18n_js_lang_toggle_button` 全 `ok`。

- [ ] **Step 7：跑绿（浏览器级，两形态）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo build --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --bin lingtai 2>&1 | tail -3
/private/tmp/lt-n4-wt/scripts/ui-verify.sh --suite pages --form both --bin /private/tmp/lt-n4-target/debug/lingtai > /tmp/lt-n4-ctrl/t4-green.log 2>&1; echo "rc=$?"
grep -n "置顶：重取到确认\|置顶：409\|passed\|PASS\|FAIL" /tmp/lt-n4-ctrl/t4-green.log | cut -c1-200 | tail -14
```

Expected: 退出码 0；pages 两形态各 `115 / 115`（批 N 三级 111 + 8d 四条）。**改过 `static/` 须在跑前重建二进制**（发布形态读二进制内嵌的前端）；整条命令后台跑、串行。

- [ ] **Step 8：提交**

```bash
git -C /private/tmp/lt-n4-wt add crates/lingtai-server/static scripts/ui-verify/suite-pages.cjs
git -C /private/tmp/lt-n4-wt commit -m "feat(webui): 详情页批准在途提案带前置条件——请求体带确认框据以渲染的目标置顶态，409 时提示「置顶状态已变化、提案未应用」并重读本行（i18n 新键 mem.st.stale）；浏览器级 8d（重取到确认之间目标被置顶 → 409、提示、重读、服务端提案仍在途）（批 N 四级 任务 4）"
git -C /private/tmp/lt-n4-wt log --oneline -2 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

Expected: 分支上一笔新提交，status 干净。

---

### Task 5: 任务审查、门、变异核验、文档随动、收口（控制器步骤）

**Files:**
- Modify: `docs/api.md:89`、`:118`；`docs/api.zh-CN.md:89`、`:118`
- Modify: `docs/architecture.md:817`、`:830`、`:1465`；`docs/architecture.zh-CN.md:743`、`:756`、`:1383`
- Modify: `docs/testing.md:812`、`:943`；`docs/testing.zh-CN.md:813`、`:938`
- Modify: `docs/milestones.md:239` 后；`docs/milestones.zh-CN.md:230` 后
- Modify: `docs/frozen-contracts.md:45` 后（第 14 条）；`docs/frozen-contracts.zh-CN.md:38` 后
- Modify: `docs/specs/README.md`（现存文件表加一行）；规格 §六 执行轨迹

**Interfaces:**
- Consumes: Task 1–4 的四笔提交。
- Produces: 合并确认点之前的分支尖端（代码尖端 + 收口记档提交）。

- [ ] **Step 1：任务审查 ×2**——Task 1+2 一组、Task 3+4 一组，各派独立审查者（sonnet），输入 = 计划对应任务段 + 报告 + `review-package`；审查在跑时不在工作树上做变异。

- [ ] **Step 2：全量门**

```bash
docker --context colima-dev ps --format '{{.Names}} {{.Status}}' | grep -c "lingtai-pg17-all\|lingtai-openldap-test"
LINGTAI_TEST_ALL_LOG=/tmp/lt-n4-ctrl/test-all.log CARGO_TARGET_DIR=/private/tmp/lt-n4-target /private/tmp/lt-n4-wt/scripts/test-all.sh > /tmp/lt-n4-ctrl/test-all.out 2>&1; echo "rc=$?"
grep -c "^test result: ok" /tmp/lt-n4-ctrl/test-all.log; grep -E "ALL PASS|EXIT rc=" /tmp/lt-n4-ctrl/test-all.out | tail -2
```

Expected: 两行容器在（计数 2）、无别的全量在跑（排队检查按 `comm` 过滤掉自身）；`ALL PASS`、`rc=0`；汇总 **2447 / 0 / 99**（= 批 N 三级校准 2443 + 4）。日志里出现连接串一律打码后再引用。

- [ ] **Step 3：变异核验**（在 `git archive` 导出的单独树 + 独立缓存 `/private/tmp/lt-n4-target-mut`，串行；每个变异跑最小相关用例集，日志落 `/tmp/lt-n4-ctrl/mut-*.log`）

| 编号 | 变异 | 预期红 |
|---|---|---|
| M1 | 两后端 apply 完全不理会期望（读后比对、WHERE 条件、0 行臂归因三道全摘——直接按 `None` 路径走） | `apply_precondition_checks_target_pinned`、`set_status_with_expectation_guards_target_pinned`、`reviewed_edit_stays_pending_when_target_pinned_during_judge`、`status_expected_target_pinned_answers_409_on_mismatch` 四个红 |
| M2 | 自动审改回不带期望（`Some(false)` → `None`） | 窗口用例红（`返回提案行而非目标行`） |
| M3 | 摘 `error_response` 的 `Stale` 臂 | REST 用例红（回 500） |
| M4 | 摘记忆服务的 `Invalid` 臂 | 门面用例红（`普通行带期望 → Invalid` 断言：实际 200 激活） |
| M5 | 前端不带键（`{ status, ...expected }` → `{ status }`） | 8d 第一条红（`staleStatus: 200`）、第二条、第四条红 |
| M6 | 前端 409 不提示不重读（`if (e.status !== 409) throw e;` 之后的处理整段摘掉、改成 `throw e`） | 8d 第二、三条红（提示空、本行 GET 只有 1 次） |
| R1 | 只摘读后比对（两后端） | **预期不红**（纵深冗余：WHERE 条件 + 0 行臂归因兜住）——记档，不冒充可杀 |
| R2 | 只摘 WHERE 条件（两后端） | **预期不红**（单进程用例下读后比对先拒；并发窗口由终审人工核） |
| R3 | 只摘 0 行臂归因（两后端，直接 `IllegalTransition`） | **预期不红**（单进程下不可达） |

M5 / M6 要重建二进制后跑 `scripts/ui-verify.sh --suite pages --form dev`。全部落盘日志；读数与规格 §四 的预期逐条对。

- [ ] **Step 4：浏览器级全套**（整条命令后台跑、串行；跑前重建二进制）

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo build --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --bin lingtai 2>&1 | tail -3
/private/tmp/lt-n4-wt/scripts/ui-verify.sh --suite all --form both --bin /private/tmp/lt-n4-target/debug/lingtai > /tmp/lt-n4-ctrl/uiv-full.log 2>&1; echo "rc=$?"
grep -n "passed\|PASS\|FAIL" /tmp/lt-n4-ctrl/uiv-full.log | cut -c1-200 | tail -10
```

Expected: `rc=0`；**653 / 653**（pages 115 / oauth 59 / console 152 × 两形态 + 沙箱自检 1；= 批 N 三级 645 + 8d 四条 × 两形态）。accept-m3 免跑（规格事实 15）。

- [ ] **Step 5（文档随动；逐字文本在控制脚本 `/tmp/lt-n4-ctrl/docs-closeout.js`，片段恰一次替换、只读干跑通过后落提交）**

| 位置 | 随动要点 |
|---|---|
| `docs/api.md:89`、`docs/api.zh-CN.md:89` | 状态裁决段：body 多 `expected_target_pinned?`；语义（批准在途提案的前置条件、事务内比对、不符 409、提案与目标不动、其余路径带键 400）；bullet 补「前置条件与 archived 守卫同款条件更新形态」 |
| `docs/api.md:118`、`docs/api.zh-CN.md:118` | applied 事件 `target_pinned` 措辞收紧：自动审的应用带前置条件，`true` 恒来自人工批准 |
| `docs/api.md:42`、`docs/api.zh-CN.md:42` | 路由表行不动（端点与门未变） |
| `docs/architecture.md:817`、`architecture.zh-CN.md:743` | 置顶面句补：应用带前置条件（Web UI 带确认时看到的置顶态、自动审恒带未置顶；存储层三道纵深；409 / 留 pending） |
| `docs/architecture.md:830`、`architecture.zh-CN.md:756` | 详情页句补：确认后的批准请求带上确认框据以渲染的置顶态，409 提示重读 |
| `docs/architecture.md:1465`、`architecture.zh-CN.md:1383` | 事件 payload 句收紧（同 api:118） |
| `docs/testing.md:812`、`testing.zh-CN.md:813` | 全量标准校准 **2447 / 99** |
| `docs/testing.md:943`、`testing.zh-CN.md:938` | 页面套件置顶面子句补 8d（重取到确认之间目标被置顶 → 带键、409、提示、重读） |
| `docs/milestones.md:239` 后、`milestones.zh-CN.md:230` 后 | 本批行 |
| `docs/frozen-contracts.md:45` 后、`frozen-contracts.zh-CN.md:38` 后 | 第 14 条：status 请求体的预告性 additive 键 `expected_target_pinned`（旧服务端忽略未知键 → 退化为不带前置条件；新服务端对不带键的旧客户端逐位同现状） |
| `docs/specs/README.md` | 现存文件表加本批行（在飞；归档巡检时摘行） |

- [ ] **Step 6：规格 §六 执行轨迹与门读数 + 收口提交**

```bash
git -C /private/tmp/lt-n4-wt add docs
git -C /private/tmp/lt-n4-wt commit -m "docs: 批 N 四级收口记档——规格 §六 执行轨迹与门、api / architecture / testing / milestones / frozen-contracts / specs 索引两语随动"
git -C /private/tmp/lt-n4-wt log --oneline -2 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

- [ ] **Step 7：整分支终审（opus）→ 修复轮 → 定向复审**——终审重点核项：① PG READ COMMITTED 下 `($11::boolean IS NULL OR pinned = $11)` 的 UPDATE 重评估语义与 0 行臂归因；② 三道纵深的冗余是否恰当、有无遗漏的写路径；③ 期望只对批准在途提案有对象（`Invalid` 臂）的调用面普查；④ 旧前端 / 新服务端、新前端 / 旧服务端两种交错。

- [ ] **Step 8：停在合并确认点**——汇报分支尖端、门读数、审查链；合并等用户令，不推送。

---

### Task 6: 修复轮（任务审查组 A Minor 1 / 组 B Minor 1）

**背景**：组 A 审查指出——写面（MCP `memory_add` / REST save）的 `sources` 是客户端可带的；带 `lt:edit:<target>` 指针的行落 pending 后，`add_reviewed` 过阈值自动批经**普通** `set_status(Active)` 走进 apply 分支、不带期望 → 目标置顶也照常应用（事件 `actor = "auto"` + `target_pinned: true`）。这是基线 `b6d54bc5` 就有的既有面，但它是规格 §二-4「`target_pinned: true` 的事件恒来自人工批准」的反例，同属「自动路径不碰置顶行上的提案」——本批一并关掉（裁定见账本）。组 B Minor 1：8d 取提示文本与轻提示自动移除之间有偶发假红窗口，改成等待与取值是同一次页面内求值。

**Files:**
- Test: `crates/lingtai-memory/tests/proposals.rs`（文末追加）
- Modify: `crates/lingtai-memory/src/service.rs:107-111`（`add_reviewed` rustdoc）、`:125-128`（procedural 判定之后）
- Modify: `crates/lingtai-memory/src/service.rs:242-243`（审计位注释）
- Modify: `scripts/ui-verify/suite-pages.cjs:567-568`（8d 取提示文本）

**Interfaces:**
- Produces: `add_reviewed` 对带提案指针的 pending 行恒留 pending（落 `memories.added`）——全量门预期改为 2447 + 1 = **2448 / 0 / 99**（规格 §四 的 2447 以本任务之后的读数为准）。

- [ ] **Step 1（文末追加）：`crates/lingtai-memory/tests/proposals.rs`——写面指针行留 pending 用例**

```rust

/// 写面自带的提案指针行不进用户写入面自动审：提案的自动应用只有自动审
/// 一条路（带判定器与置顶前置条件）——置信度达标也留 pending、目标不动。
#[tokio::test]
async fn reviewed_add_with_proposal_pointer_stays_pending() {
    let dir = tempdir();
    let lt = lt(&dir);
    let policy = review_policy(0.5);
    let t = active(&lt, "personal:u1").await;
    let out = lt
        .add_reviewed(
            NewMemory {
                sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
                ..default_episodic("personal:u1")
            },
            Some(&policy),
        )
        .await
        .unwrap();
    assert_ne!(out.id, t.id, "返回提案行而非目标行");
    assert_eq!(
        out.status,
        MemoryStatus::Pending,
        "带提案指针的行留 pending"
    );
    let fresh = lt.get(&t.id).await.unwrap().unwrap();
    assert_eq!(fresh.body, t.body, "目标正文不动");
    assert!(
        events(&lt, "memory.edit_applied").await.is_empty(),
        "无 applied 事件"
    );

    // 正向对照：同一策略下不带指针的行照常自动批
    let plain = lt
        .add_reviewed(default_episodic("personal:u1"), Some(&policy))
        .await
        .unwrap();
    assert_eq!(plain.status, MemoryStatus::Active, "不带指针的行自动批");
}
```

- [ ] **Step 2：跑红（行为红）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals reviewed_add_with_proposal_pointer_stays_pending 2>&1 | tail -20
```

Expected: FAIL——行为红在 `assert_ne!` 的「返回提案行而非目标行」（写面指针行被自动批、apply 把目标改写了并返回目标行）。

- [ ] **Step 3（替换）：`crates/lingtai-memory/src/service.rs`——`add_reviewed` rustdoc 补留审条件**

```text
    /// 用户写入面自动审（仅判落 pending 的行）：无 policy / procedural /
    /// 低置信 / 矛盾预检命中（同 scope active BM25 top-5 排除自命中、分数
    /// ≥ floor）留 pending 落 `memories.added`；通过则翻 Active 落
    /// `memories.approved`（payload 可复演决策）。
```

```rust
    /// 用户写入面自动审（仅判落 pending 的行）：无 policy / procedural /
    /// 带提案指针 / 低置信 / 矛盾预检命中（同 scope active BM25 top-5 排除
    /// 自命中、分数 ≥ floor）留 pending 落 `memories.added`；通过则翻
    /// Active 落 `memories.approved`（payload 可复演决策）。
```

- [ ] **Step 4（锚点后插入）：`crates/lingtai-memory/src/service.rs`——带提案指针的行留 pending**

```text
        if mem.type_ == lingtai_types::model::MemoryType::Procedural {
            self.audit_memory_added(&mem).await;
            return Ok(mem);
        }
```

```rust
        // 带提案指针的行不进用户写入面自动审：提案的自动应用只有自动审
        // 一条路（带判定器与置顶前置条件）——写面自带的指针行留 pending 人审
        if proposal_kind_of(&mem.sources).is_some() {
            self.audit_memory_added(&mem).await;
            return Ok(mem);
        }
```

- [ ] **Step 5（替换）：`crates/lingtai-memory/src/service.rs`——审计位注释点明两条自动路径都进不到**

```text
                // `target_pinned`：应用时目标已置顶。自动审的应用带「期望
                // 未置顶」的前置条件，true 恒来自人工批准——以 actor 判别
```

```rust
                // `target_pinned`：应用时目标已置顶。自动路径进不到这里（自动审
                // 的应用带「期望未置顶」，写面指针行不进自动批）——true 恒来自
                // 人工批准；筛选仍以 actor 判别
```

- [ ] **Step 6（替换）：`scripts/ui-verify/suite-pages.cjs`——8d 取提示文本：等待与取值同一次页面内求值**

```text
    await page.waitForSelector("#lt-message .item.err", { timeout: 15000 }).catch(() => null);
    const staleTip = await page.textContent("#lt-message .item.err", { timeout: 2000 }).catch(() => "");
```

```js
    // 等待与取文本是同一次页面内求值：轻提示 2.8 秒后自动移除，分两步取会
    // 偶发扑空（假红）
    const staleTip = await page.waitForFunction(() =>
      document.querySelector("#lt-message .item.err")?.textContent ?? null, null, { timeout: 15000 })
      .then((h) => h.jsonValue()).catch(() => "");
```

- [ ] **Step 7：格式化与 lint**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo fmt --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --all
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo clippy --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --workspace --all-targets -- -D warnings 2>&1 | tail -15
```

Expected: clippy 无告警。

- [ ] **Step 8：跑绿（记忆层）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals 2>&1 | tail -12
```

Expected: `test result: ok`，17 条全过（16 + 新 1）；`reviewed_add_with_proposal_pointer_stays_pending ... ok`。

- [ ] **Step 9：跑绿（浏览器级两形态；跑前重建二进制）**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo build --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --bin lingtai 2>&1 | tail -3
/private/tmp/lt-n4-wt/scripts/ui-verify.sh --suite pages --form both --bin /private/tmp/lt-n4-target/debug/lingtai > /tmp/lt-n4-ctrl/t6-green.log 2>&1; echo "rc=$?"
grep -n "置顶：重取到确认\|置顶：409\|== .* passed ==" /tmp/lt-n4-ctrl/t6-green.log | cut -c1-200
```

Expected: 退出码 0；`231 / 231`，8d 四条两形态 PASS。

- [ ] **Step 10：提交**

```bash
git -C /private/tmp/lt-n4-wt add crates/lingtai-memory scripts/ui-verify/suite-pages.cjs docs/superpowers/plans/2026-12-18-pinned-apply-precondition.md
git -C /private/tmp/lt-n4-wt commit -m "fix(review): 任务审查修复轮——写面自带的提案指针行不进用户写入面自动审（关掉「置信度自动批」绕过置顶前置条件的既有旁路，恒留 pending 人审）+ 用例；审计位注释点明两条自动路径都进不到置顶目标；浏览器级 8d 取提示文本改成等待与取值同一次页面内求值（去偶发假红窗口）（批 N 四级 任务 6）"
git -C /private/tmp/lt-n4-wt log --oneline -2 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

Expected: 分支上一笔新提交，status 干净。其后重跑全量门（预期 **2448 / 0 / 99**）与浏览器级全套（预期 **653 / 653**），补变异 M7（摘 Task 6 Step 4 的指针判定 → 新用例红）。
---

### Task 7: 修复波次补丁——apply 事务内的「提案行与目标同 scope」守卫（越界面）

**背景**：控制器自查（任务审查修复轮之后）发现基线既有的越界面——写面（REST save / MCP `memory_add`）的 `sources` 客户端可带、入口不校验保留指针前缀；带 `lt:edit:` / `lt:deprecate:` 指针的行落在本人的 scope（`personal:<user>` 本人缺省 admin），而批准（`POST /api/memories/{id}/status`）查的是**提案行所在 scope** 的 Admin；两后端 `apply_memory_proposal` 按指针里的 id 取目标、不看两行的 scope 关系 → 本 scope 的 admin 批准一条指向别处目标的伪造行，别处（别人的个人库、团队库）的记忆被改写或置 conflict。修复轮（Task 6）关掉的是它的全自动变体；人工批准这一支由本任务在唯一的 apply 咽口关掉。合法提案行由 `propose_memory_edit` / `propose_memory_deprecation` 恒落在 `target.scope`，所以「提案行与目标同 scope」是不变量，守卫对合法流程零影响。写面入口拒绝保留指针前缀牵涉的测试夹具面宽（mcp / server 多处用指针造数据、upsert-by-source 的 `source` 也并入 `sources`），不在本任务，记规格 §七 后续账置顶。

**Files:**
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`（`apply_memory_proposal`：目标读之后加守卫；rustdoc 压回 3 行；文案单点）
- Modify: `crates/lingtai-store/src/pg/memories.rs`（`apply_memory_proposal`：同款守卫；rustdoc 压回 2 行）
- Modify: `crates/lingtai-store/src/sqlite/mod.rs`、`crates/lingtai-store/src/pg/mod.rs`（再导出 / 导入清单）
- Test: `crates/lingtai-store/src/dual_tests/memories.rs`（双后端用例 1 个）、`crates/lingtai-memory/tests/proposals.rs`（门面回归 1 个）

**Interfaces:**
- Produces: 两后端 `apply_memory_proposal` 在目标读之后、archived 守卫之前比对 `proposal.scope` 与 `target.scope`，不同 → `CoreError::IllegalTransition`（REST 422），提案与目标都不动、无版本残留；文案单点 `cross_scope_proposal_msg(proposal_id, target_id)`（`sqlite/memories.rs` `pub(crate)`，PG 经 `pg/mod.rs` 导入清单复用）。全量门预期改为 2448 + 2 = **2450 / 0 / 99**（规格 §四 的读数以本任务之后为准）。

- [ ] **Step 1（替换）：`crates/lingtai-store/src/dual_tests/memories.rs`——导入清单补 `DEPRECATE_PROPOSAL_POINTER_PREFIX`**

```text
    CoreError, EDIT_PROPOSAL_POINTER_PREFIX, Memory, MemoryStatus, MemoryType, NewMemory,
    ProposalPatch,
```

```rust
    CoreError, DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, Memory,
    MemoryStatus, MemoryType, NewMemory, ProposalPatch,
```

- [ ] **Step 2（锚点后插入）：`crates/lingtai-store/src/dual_tests/memories.rs`——伪造提案行夹具 + 跨 scope 用例（提案族小节内、版本链用例之前）**

```text
            "[{name}] 已归档提案重放拒"
        );
    }
}
```

```rust


/// 伪造提案行夹具：写面的 `sources` 可自带指针——落在本 scope、指向
/// 别处的目标。
async fn forged_pointer_row(b: &dyn StoreBackend, scope: &str, source: String) -> Memory {
    b.add_memory(&NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: None,
        body: "伪造的编辑正文十个汉字以上".into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources: vec![source],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// 同 scope 守卫：提案行与目标不同 scope（写面 `sources` 自带指针的伪造
/// 行）→ 拒，目标与提案行都不动、无版本残留；同 scope 指针行照常应用。
#[tokio::test]
async fn apply_rejects_cross_scope_proposal() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let victim = active_memory(b.as_ref(), "personal:victim").await;
        let versions = b.list_versions(&victim.id).await.unwrap().len();
        // edit 与 deprecate 两种指针；带不带置顶前置条件都在守卫处拒
        for (prefix, expected) in [
            (EDIT_PROPOSAL_POINTER_PREFIX, None),
            (DEPRECATE_PROPOSAL_POINTER_PREFIX, Some(false)),
        ] {
            let forged = forged_pointer_row(
                b.as_ref(),
                "personal:attacker",
                format!("{prefix}{}", victim.id),
            )
            .await;
            let err = b
                .apply_memory_proposal(&forged.id, "attacker", "approve", expected)
                .await
                .unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(s)) if s.contains("outside its scope")),
                "[{name}] 跨 scope 提案拒：{err:#}"
            );
            let fresh = b.get_memory(&victim.id).await.unwrap().unwrap();
            assert_eq!(fresh.status, MemoryStatus::Active, "[{name}] 目标状态不动");
            assert_eq!(fresh.body, victim.body, "[{name}] 目标正文不动");
            assert_eq!(
                b.list_versions(&victim.id).await.unwrap().len(),
                versions,
                "[{name}] 目标无版本残留"
            );
            let row = b.get_memory(&forged.id).await.unwrap().unwrap();
            assert_eq!(
                row.status,
                MemoryStatus::Pending,
                "[{name}] 伪造行留 pending"
            );
        }
        // 正向对照：同 scope 的指针行照常应用（批准者对本 scope 有裁决权）
        let same = forged_pointer_row(
            b.as_ref(),
            "personal:victim",
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", victim.id),
        )
        .await;
        b.apply_memory_proposal(&same.id, "victim", "approve", None)
            .await
            .unwrap();
        let fresh = b.get_memory(&victim.id).await.unwrap().unwrap();
        assert_eq!(
            fresh.body, "伪造的编辑正文十个汉字以上",
            "[{name}] 同 scope 应用"
        );
    }
}
```

- [ ] **Step 3（文末追加）：`crates/lingtai-memory/tests/proposals.rs`——越界面回归用例（攻击路径整链：写面落伪造行 → 本人批准 → 拒）**

```rust

/// 越界面回归：写面 `sources` 自带指针的伪造行（落在本人的 scope）被本
/// scope 批准后不得改写别的 scope 的目标——edit / deprecate 两种指针都拒。
#[tokio::test]
async fn forged_cross_scope_proposal_is_rejected_on_approve() {
    let dep_prefix = DEPRECATE_PROPOSAL_POINTER_PREFIX;
    let dir = tempdir();
    let lt = lt(&dir);
    let victim = active(&lt, "personal:victim").await;
    let team_memory = active(&lt, "team:core").await;
    let forged = |sources: Vec<String>| NewMemory {
        sources,
        ..default_episodic("personal:attacker")
    };
    let edit_row = lt
        .add_reviewed(
            forged(vec![format!(
                "{EDIT_PROPOSAL_POINTER_PREFIX}{}",
                team_memory.id
            )]),
            None,
        )
        .await
        .unwrap();
    let deprecate_row = lt
        .add_reviewed(forged(vec![format!("{dep_prefix}{}", victim.id)]), None)
        .await
        .unwrap();
    for row in [&edit_row, &deprecate_row] {
        let err = lt
            .set_status(&row.id, MemoryStatus::Active, "attacker", "approve")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(s)) if s.contains("outside its scope")),
            "跨 scope 提案拒：{err:#}"
        );
    }
    let fresh = lt.get(&victim.id).await.unwrap().unwrap();
    assert_eq!(
        fresh.status,
        MemoryStatus::Active,
        "别的个人库的目标状态不动"
    );
    let fresh = lt.get(&team_memory.id).await.unwrap().unwrap();
    assert_eq!(fresh.body, team_memory.body, "团队库的目标正文不动");
}
```

- [ ] **Step 4：跑红（行为红）**

```bash
pg_env
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-store --lib dual_tests::memories::apply_rejects_cross_scope_proposal 2>&1 | tail -14
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals forged_cross_scope_proposal_is_rejected_on_approve 2>&1 | tail -14
```

Expected: 两条都 FAIL，且是行为红——`called `Result::unwrap_err()` on an `Ok` value: Memory { … scope: "personal:victim" … body: "伪造的编辑正文十个汉字以上" …`（store 侧；两臂同一形态，PG 臂经 `pg_env` 注入的 DSN 真跑）与 `… scope: "team:core" …`（记忆层）：不带守卫时伪造行真的改写了别处的目标。

- [ ] **Step 5（锚点后插入）：`crates/lingtai-store/src/sqlite/memories.rs`——同 scope 守卫（目标读之后、archived 守卫之前——此前的读都不落库）**

```text
        let target = fetch_memory(&tx, &target_id)?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
```

```rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；写面的 `sources` 客户端可带指针，
        // 跨 scope 的伪造行在这里拒——批准权查的是提案行所在 scope）
        if target.scope != proposal.scope {
            return Err(CoreError::IllegalTransition(cross_scope_proposal_msg(
                proposal_id,
                &target_id,
            ))
            .into());
        }
```

- [ ] **Step 6（锚点后插入）：`crates/lingtai-store/src/pg/memories.rs`——同 scope 守卫（与 SQLite 版同一文本）**

```text
        let target = fetch_memory_tx(&mut tx, &target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
```

```rust
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；写面的 `sources` 客户端可带指针，
        // 跨 scope 的伪造行在这里拒——批准权查的是提案行所在 scope）
        if target.scope != proposal.scope {
            return Err(CoreError::IllegalTransition(cross_scope_proposal_msg(
                proposal_id,
                &target_id,
            ))
            .into());
        }
```

- [ ] **Step 7（锚点后插入）：`crates/lingtai-store/src/sqlite/memories.rs`——文案单点 `cross_scope_proposal_msg`（与 `stale_pinned_msg` 同处、同一复用路径）**

```text
    format!("memory {id} is {actual}, expected {want}")
}
```

```rust


/// 提案行与目标不同 scope 的拒绝文案（合法提案行恒落在目标同 scope）。
/// pub(crate)：pg 复用同一文案。
pub(crate) fn cross_scope_proposal_msg(proposal_id: &str, target_id: &str) -> String {
    format!("proposal {proposal_id} cannot target memory {target_id} outside its scope")
}
```

- [ ] **Step 8（替换）：`crates/lingtai-store/src/sqlite/mod.rs`——再导出清单补 `cross_scope_proposal_msg`**

```text
pub(crate) use memories::{
    SnapshotRow, illegal_archived_msg, memory_snapshot_json, parse_snapshot_full, stale_pinned_msg,
};
```

```rust
pub(crate) use memories::{
    SnapshotRow, cross_scope_proposal_msg, illegal_archived_msg, memory_snapshot_json,
    parse_snapshot_full, stale_pinned_msg,
};
```

- [ ] **Step 9（替换）：`crates/lingtai-store/src/pg/mod.rs`——导入清单补 `cross_scope_proposal_msg`**

```text
use crate::sqlite::{
    SnapshotRow, illegal_archived_msg, memory_snapshot_json, monotonic_event_ulid, new_ulid,
    parse_snapshot_full, seed_monotonic_event_ulid_db, stale_pinned_msg,
};
```

```rust
use crate::sqlite::{
    SnapshotRow, cross_scope_proposal_msg, illegal_archived_msg, memory_snapshot_json,
    monotonic_event_ulid, new_ulid, parse_snapshot_full, seed_monotonic_event_ulid_db,
    stale_pinned_msg,
};
```

- [ ] **Step 10（替换）：`crates/lingtai-store/src/sqlite/memories.rs`——`apply_memory_proposal` 的 rustdoc 压回 3 行（事务序单句 + 指向架构文档 §8.2）**

```text
    /// 批准 apply：单事务——提案 pending 校验 →
    /// 指针解析 kind/target → 目标 archived 守卫 → 置顶前置条件（期望态
    /// 不符即拒；同款条件下沉目标 UPDATE 的 WHERE）→ edit：快照 + 整体
    /// 改写（sources 保目标自带，status 保持目标现状）/ deprecate：快照 +
    /// 置 conflict → 提案行快照 + 归档（reason="proposal applied"）→ 提交
    /// 前统一重取目标行返回（两分支只落库，最简形态）。
```

```rust
    /// 批准 apply：单事务——pending 校验 → 指针解析 → 同 scope 守卫 →
    /// archived 守卫 → 置顶前置条件 → 改写目标 → 提案行归档；各道的语义
    /// 与双后端等价口径见 docs/architecture.md §8.2。
```

- [ ] **Step 11（替换）：`crates/lingtai-store/src/pg/memories.rs`——`apply_memory_proposal` 的 rustdoc 压回 2 行**

```text
    /// 批准 apply——SQLite 版逐步等价：单事务（提案
    /// pending 校验 → 指针解析 kind/target → 目标 archived 守卫 → 置顶
    /// 前置条件（期望态不符即拒；同款条件下沉目标 UPDATE 的 WHERE）→
    /// edit：快照 + 整体改写（sources 保目标自带，status 保持目标现状）/
    /// deprecate：快照 + 置 conflict → 提案行快照 + 归档（reason =
    /// "proposal applied"）→ 提交前统一重取目标行返回）。
```

```rust
    /// 批准 apply：与 SQLite 版同一事务序、逐语义等价（双后端等价铁则；
    /// 差异只在方言与锁形态）。
```

- [ ] **Step 12：格式化与 lint**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo fmt --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --all
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo clippy --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --workspace --all-targets -- -D warnings 2>&1 | tail -15

```

Expected: clippy 无告警；`git -C /private/tmp/lt-n4-wt diff --stat` 只含本任务的 6 个文件（fmt 对计划里的块零重排——块按 fmt 实际输出定形）。

- [ ] **Step 13：跑绿（store 双后端 + 提案族 + 记忆层）**

```bash
pg_env
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-store --lib dual_tests::memories 2>&1 | tail -4
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-store --lib dual_tests::pinned 2>&1 | tail -4
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-store --lib sqlite::tests::handoffs_proposals 2>&1 | tail -4
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals 2>&1 | tail -4
```

Expected: 四段都 `test result: ok`——`dual_tests::memories` 37 条（36 + 新 1，两臂在同一用例内）、`dual_tests::pinned` 7 条、`sqlite::tests::handoffs_proposals` 12 条、记忆层 `proposals` 18 条（17 + 新 1）。

- [ ] **Step 14：变异 M8（两后端守卫条件改恒假）→ 两条新用例红；门**

```bash
# 变异树按新代码尖端原位覆盖后（修复波次只改既有文件）：node /tmp/lt-n4-ctrl/mutate.js M8 …
bash /tmp/lt-n4-ctrl/mut.sh M8   # 期望 killed ×2（store 双后端用例 / 记忆层回归用例）
bash /tmp/lt-n4-ctrl/gate.sh     # 全量门：ALL PASS、2450 / 0 / 99
```

Expected: M8 两条 killed（行为红同 Step 4）；全量门 `ALL PASS`、**2450 / 0 / 99**。本任务不动 `static/` 与 Web 路由——浏览器级全套读数（653 / 653）按面等价口径沿用，若同一修复波次里另有前端改动则整套重跑。

- [ ] **Step 15：提交**

```bash
git -C /private/tmp/lt-n4-wt add crates/lingtai-store crates/lingtai-memory docs/superpowers/plans/2026-12-18-pinned-apply-precondition.md
git -C /private/tmp/lt-n4-wt commit -m "fix(security): apply 事务内的「提案行与目标同 scope」守卫——写面 sources 可自带提案指针、批准权查的是提案行所在 scope，跨 scope 的伪造提案行被本 scope 的 admin 批准后会改写别处的记忆（基线既有的越界面）；两后端在目标读之后比对 scope（不同 → IllegalTransition / 422，提案与目标都不动）+ 双后端用例与门面回归用例；apply 的 rustdoc 压回 ≤3 行"
git -C /private/tmp/lt-n4-wt log --oneline -2 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

Expected: 分支上一笔新提交，status 干净。

---

### Task 8: 终审修复波次——结构性打磨（F-3 / F-4 / F-7 / F-8 / F-9 / F-14）

**背景**：整分支终审（`ctrl/final-review.md`）结论「可停在合并确认点」，Critical 0 / Important 0 / Minor 14。其中落代码的六条并成一次修复波次；F-13（写面指针根因）的越界面由 Task 7 关掉、入口校验记后续账；F-1 / F-2 / F-6 / F-11 / F-12 属记档口径，随文档随动落；F-5（`i18n.js` 存量超 2000 行）与 F-10（并入 A-2）记后续账。

**Files:**
- Modify: `crates/lingtai-memory/src/facade.rs`（导入清单；`set_status_with_expectation` 前补空行〔F-14〕；`review_proposal` 的 Err 臂对 `Stale` 单列〔F-8〕）
- Modify: `crates/lingtai-memory/src/service.rs`（审计位注释口径〔F-9〕）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs`（`apply_memory_proposal` rustdoc 压回 3 行〔F-4〕）
- Modify: `crates/lingtai-server/src/api/memories.rs`（`SetStatusRequest` rustdoc 压回 3 行〔F-4〕）
- Modify: `crates/lingtai-server/static/js/memory-detail.js`（置顶位快照与弹框文案同一段同步代码〔F-3〕）
- Test: `crates/lingtai-memory/tests/proposals.rs`（修复轮用例补 `memories.added` 断言〔F-7〕）

**Interfaces:**
- Produces: 零行为变化（F-3 是前端取值时点的结构化、F-8 是日志级别与文案）；rustdoc 回到 ≤3 行。动了 `static/` → 浏览器级全套须重跑。

- [ ] **Step 1（替换）：`crates/lingtai-memory/src/facade.rs`——导入清单补 `CoreError`**

```text
    ConflictAction, ConflictRecord, ConflictSide, Memory, MemoryStatus, NewEvent, NewMemory,
    NewTranscript, ProposalKind, ProposalPatch, TranscriptRecord, proposal_kind_of,
```

```rust
    ConflictAction, ConflictRecord, ConflictSide, CoreError, Memory, MemoryStatus, NewEvent,
    NewMemory, NewTranscript, ProposalKind, ProposalPatch, TranscriptRecord, proposal_kind_of,
```

- [ ] **Step 2（替换）：`crates/lingtai-memory/src/facade.rs`——新 rustdoc 前补空行**

```text
        self.mem_svc().set_status(id, status, actor, reason).await
    }
    /// [`Self::set_status`] 的知情确认形态：带期望目标置顶态批准在途提案
```

```rust
        self.mem_svc().set_status(id, status, actor, reason).await
    }

    /// [`Self::set_status`] 的知情确认形态：带期望目标置顶态批准在途提案
```

- [ ] **Step 3（替换）：`crates/lingtai-memory/src/facade.rs`——自动审的 Err 臂对 `Stale` 单列（预期的并发结果不升 warn）**

```text
            Err(e) => {
                tracing::warn!(proposal_id = %proposal.id, error = %e,
                    "proposal auto-review apply failed; proposal stays pending");
                None
            }
```

```rust
            Err(e) => {
                // Stale 是预期的并发结果（判定器调用期间目标被置顶），不是
                // 故障——不升 warn，免得运维把一次人机竞态读成自动审故障
                if matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))) {
                    tracing::info!(proposal_id = %proposal.id, error = %e,
                        "auto-review apply skipped: target pinned while judging; stays pending");
                } else {
                    tracing::warn!(proposal_id = %proposal.id, error = %e,
                        "proposal auto-review apply failed; proposal stays pending");
                }
                None
            }
```

- [ ] **Step 4（替换）：`crates/lingtai-memory/src/service.rs`——审计位注释口径收窄（知情确认以请求是否带键为准，不以 actor 为准）**

```text
                // `target_pinned`：应用时目标已置顶。自动路径进不到这里（自动审
                // 的应用带「期望未置顶」，写面指针行不进自动批）——true 恒来自
                // 人工批准；筛选仍以 actor 判别
```

```rust
                // `target_pinned`：应用时目标已置顶。内置的两条自动路径（自动
                // 审、写面置信度自动批）都进不到这里——true 只出自经状态面以
                // 用户身份做出的批准；知情确认以请求是否带键为准，不以
                // actor 为准
```

- [ ] **Step 5（替换）：`crates/lingtai-store/src/backend/trait_def.rs`——契约 rustdoc 压回 3 行**

```text
    /// 批准提案：单事务——提案 pending 校验（非
    /// pending → IllegalTransition）→ sources 指针解析 kind/target（无指针
    /// → IllegalTransition；目标缺失 → NotFound）→ 目标 archived 守卫 →
    /// 置顶前置条件（`expected_target_pinned` 与目标现值不符 → Stale，
    /// 提案与目标都不动；条件同款下沉目标 UPDATE 的 WHERE——`None` 恒真）
    /// → edit：快照 + 整体改写（sources 保目标自带，status 保持目标
    /// 现状）/ deprecate：快照 + 置 conflict → 提案行快照 + 归档（快照
    /// reason = "proposal applied"）。返回**更新后的目标行**。
```

```rust
    /// 批准提案：单事务改写目标并归档提案行，返回**更新后的目标行**；拒绝
    /// 形态（IllegalTransition / NotFound / Stale）与事务序见
    /// docs/architecture.md §8.2。
```

- [ ] **Step 6（替换）：`crates/lingtai-server/src/api/memories.rs`——请求体 rustdoc 压回 3 行**

```text
/// POST /api/memories/{id}/status：{status, reason?}。reason 缺省（或
/// 空串）时落实义默认 "status change via REST"（版本链不落无
/// 信息量的空串）。非法转换 422——
/// 简化状态机：仅 archived→其他一律拒绝（复活走 rollback），其余转换均合法
/// （pending→active=批准、→archived=驳回、active→conflict=标记矛盾、
/// conflict→active=裁决通过 等）。archived 守卫由 store 层单事务条件更新
/// 原子判定（get→act 竞态不再复活归档行），拒绝经
/// CoreError::IllegalTransition → 422；缺 id → NotFound → 404。可选键
/// `expected_target_pinned`（知情确认的前置条件）：批准在途提案时带上
/// 确认时看到的目标置顶态，apply 事务内不符 → CoreError::Stale → 409。
```

```rust
/// `POST /api/memories/{id}/status` 的请求体：`status`、可选 `reason`（缺省或
/// 空串落实义默认）与可选的 `expected_target_pinned`（批准在途提案的知情确认
/// 前置条件）；状态机、状态码与前置条件语义见 docs/api.md §1.1。
```

- [ ] **Step 7（替换）：`crates/lingtai-memory/tests/proposals.rs`——修复轮用例补 `memories.added` 断言**

```text
    assert!(
        events(&lt, "memory.edit_applied").await.is_empty(),
        "无 applied 事件"
    );

    // 正向对照：同一策略下不带指针的行照常自动批
```

```rust
    assert!(
        events(&lt, "memory.edit_applied").await.is_empty(),
        "无 applied 事件"
    );
    assert_eq!(
        events(&lt, "memories.added").await.len(),
        1,
        "留审落一条 memories.added"
    );

    // 正向对照：同一策略下不带指针的行照常自动批
```

- [ ] **Step 8（替换）：`crates/lingtai-server/static/js/memory-detail.js`——声明请求体片段**

```text
  if (status === "active" && isLiveProposal(state.m)) {
    const target = state.m.proposal_target;
```

```js
  let expected = {};
  if (status === "active" && isLiveProposal(state.m)) {
    const target = state.m.proposal_target;
```

- [ ] **Step 9（替换）：`crates/lingtai-server/static/js/memory-detail.js`——置顶位快照与弹框文案在同一段同步代码里定下来**

```text
    conf.okText = t("rev.st.approve.ok");
    if (state.m.proposal_target_pinned === true) {
      conf.body += `\n${t("rev.pinned.target.tip", { id: target })}`;
      conf.danger = true;
    }
  }
  if (!(await confirmAction(conf))) return;
  // 知情确认的前置条件：批准在途提案时带上确认框据以渲染的目标置顶态
  //（键缺席按未置顶——目标实为置顶则 409，重读后下一次确认必带 danger）
  const expected = status === "active" && isLiveProposal(state.m)
    ? { expected_target_pinned: state.m.proposal_target_pinned === true }
    : {};
```

```js
    conf.okText = t("rev.st.approve.ok");
    // 知情确认的前置条件：批准在途提案时带上确认框据以渲染的目标置顶态
    //（键缺席按未置顶——目标实为置顶则 409，重读后下一次确认必带 danger）。
    // 这份快照与弹框文案在同一段同步代码里定下来：确认期间的任何重读都改
    // 不了请求体——用户看到的与声明的一致
    expected = { expected_target_pinned: state.m.proposal_target_pinned === true };
    if (expected.expected_target_pinned) {
      conf.body += `\n${t("rev.pinned.target.tip", { id: target })}`;
      conf.danger = true;
    }
  }
  if (!(await confirmAction(conf))) return;
```

- [ ] **Step 10：格式化与 lint**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo fmt --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --all
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo clippy --manifest-path /private/tmp/lt-n4-wt/Cargo.toml --workspace --all-targets -- -D warnings 2>&1 | tail -15
```

Expected: clippy 无告警；fmt 对计划里的块零重排。

- [ ] **Step 11：跑绿（局部）**

```bash
pg_env
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-memory --test proposals 2>&1 | tail -4
CARGO_TARGET_DIR=/private/tmp/lt-n4-target cargo test --manifest-path /private/tmp/lt-n4-wt/Cargo.toml -p lingtai-server --test proposals 2>&1 | tail -4
```

Expected: 记忆层 `proposals` 19 条（17 + Task 6 的 1 条〔现含 `memories.added` 断言〕+ Task 7 的 1 条）、REST `proposals` 全过。

- [ ] **Step 12：变异与门**

```bash
# 变异树按新代码尖端原位覆盖后：M5 / M6（前端，须用变异树自建二进制）、M8（Task 7）
FORCE_BUILD=1 bash /tmp/lt-n4-ctrl/mut-ui.sh
bash /tmp/lt-n4-ctrl/mut.sh M8a; bash /tmp/lt-n4-ctrl/mut.sh M8b
bash /tmp/lt-n4-ctrl/gate.sh
bash /tmp/lt-n4-ctrl/uiv.sh
```

Expected: M5 / M6 / M8a / M8b 全部 killed；全量门 `ALL PASS`、**2450 / 0 / 99**；浏览器级全套 **653 / 653**（动了 `static/`，整套重跑）。

- [ ] **Step 13：提交**

```bash
git -C /private/tmp/lt-n4-wt add crates docs/superpowers/plans/2026-12-18-pinned-apply-precondition.md
git -C /private/tmp/lt-n4-wt commit -m "fix(review): 整分支终审修复波次——详情页把置顶位快照与弹框文案放在同一段同步代码里（请求体不再在确认之后读 state.m）；自动审对预期的 Stale 单列 info 不升 warn；审计位注释口径收窄（知情确认以请求是否带键为准，不以 actor 为准）；apply 契约 / 请求体 rustdoc 压回 ≤3 行、指针指向架构与接口文档；修复轮用例补 memories.added 断言；门面新 rustdoc 前补空行"
git -C /private/tmp/lt-n4-wt log --oneline -3 | cut -c1-90
git -C /private/tmp/lt-n4-wt status --short
```

Expected: 分支上一笔新提交，status 干净。
