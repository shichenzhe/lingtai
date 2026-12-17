# 奥卡姆退役批 A：decay / quality 退役 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 删掉 dream 的 `decay` 与 `quality` 两个 pass 及其全部生产面，dream 由十一 pass 收到九个，`/api/stats` 的 dream 段保持六键而退役两键恒为 null。

**Architecture:** 纯删除，不动检索路径与任何 prompt。删除面分四层：提炼库（模块、`PASS_ORDER`、再导出）、存储契约（随唯一调用方一并退役的方法，两后端实现 + 桥 + 视图 + 三处测试替身）、调度与配置（分派臂、配置键、无 chat 判据）、观测面（stats 不再回放退役两类、统计卡与文案）。事件常量、事件目录项、审计白名单保留作历史只读。

**Tech Stack:** Rust 2024（workspace 12 crates，SQLite / PG 双后端）、axum、原生 JS 前端（`crates/lingtai-server/static/`）、toml 配置、wiremock / tempfile 测试夹具。

**Spec:** `docs/specs/2026-12-12-occam-a-retire-inert.md`（总账 `docs/specs/2026-12-12-occam-program.md`）

## Global Constraints

- 退役即删：不留开关、不留别名、不加兼容期（spec R-A-1）。
- `/api/stats` 的 dream 段六键与顺序不变：encode / audit / upgrade / merge / decay / quality；`decay`、`quality` 恒为 null，不再从 events 回放（spec R-A-2）。
- `EVENT_DREAM_DECAY`、`EVENT_DREAM_QUALITY` 两个常量、`kind_catalog.rs` 的两条目录项、`audit.rs` 的 `AUDIT_KINDS` 两项保留，只删生产者（spec R-A-3）。
- 不动：`last_accessed_at`、`touch_accessed`、检索期 recency 加权、`expires_at`、as-of 读取（`get_memory_as_of` 与 `GET /api/memories/{id}?at=`）、`/api/stats` 的 `invalidation` 段（含 `by_decay` 与前端键 `stat.inval.by_decay`）、`[governance] auto_invalidate` 的代码。
- 不做数据迁移；不改任何 prompt；不改检索可见性。本批无行为门。
- 注释规范：rustdoc ≤ 3 行；不写里程碑编号考古注释（新写的注释里不要出现 M7、M33 这类编号）；注释、提交信息、文档用中文，标识符保持原文。
- lint 门：`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 必须过。删代码后若有夹具、`use` 变成未使用，一并删（`--all-targets` 下测试代码的 dead_code 同样是红）。
- 生产文件 < 2000 行；对外 pub trait ≤ 20 方法（本批只减不增）。
- 存储契约删方法：两后端实现、两个 `backend_bridge` 转发、`views.rs` 视图方法、三处测试替身（`crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-graph/tests/graph_hits.rs`）必须同一提交内删干净。
- 全量测试只能串行跑；经 `scripts/test-all.sh` 跑时 PG / LDAP 容器未起是响亮红。
- 结构性 git 事实（父指针、拓扑）用 `rtk proxy git …` 原始命令看。
- 每条 Bash 命令前缀（本机 `rtk`、`cargo`、`docker` 不在缺省 PATH）：
  `export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`
- 构建/测试一律设独立缓存目录：`export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target`（复用别的检出路径的缓存会跑旧二进制）。

---

### Task 0: 工作树、分支与文档落档

**Files:**
- 新建工作树：`/private/tmp/lt-occam-a-wt`，分支 `occam-a-retire-inert`，基线 = 本地 `main`
- Copy: `docs/specs/2026-12-12-occam-program.md`、`docs/specs/2026-12-12-occam-a-retire-inert.md`、`docs/specs/2026-12-13-occam-j-occurred-at.md`、`docs/specs/README.md`、`docs/superpowers/plans/2026-12-12-occam-a-retire-inert.md`（本文件）

**Interfaces:**
- Produces: 后续所有任务的工作目录 `/private/tmp/lt-occam-a-wt`（下文记作 `<WT>`）。

spec、总账与本 plan 目前只在主工作区、未提交。它们随批次分支入库；合并与推送一律等用户发话。

- [ ] **Step 1: 建工作树**

按 `superpowers:using-git-worktrees` 技能的流程建隔离工作树；等价命令：

```bash
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd /Users/hjx/workspace/lingtai
git worktree add /private/tmp/lt-occam-a-wt -b occam-a-retire-inert main
```

- [ ] **Step 2: 把在飞文档拷进工作树**

```bash
cd /Users/hjx/workspace/lingtai
cp docs/specs/2026-12-12-occam-program.md \
   docs/specs/2026-12-12-occam-a-retire-inert.md \
   docs/specs/2026-12-13-occam-j-occurred-at.md \
   docs/specs/README.md \
   /private/tmp/lt-occam-a-wt/docs/specs/
cp docs/superpowers/plans/2026-12-12-occam-a-retire-inert.md \
   /private/tmp/lt-occam-a-wt/docs/superpowers/plans/
```

- [ ] **Step 3: 提交**

```bash
cd /private/tmp/lt-occam-a-wt
git add docs/specs docs/superpowers/plans/2026-12-12-occam-a-retire-inert.md
git commit -m "docs: 奥卡姆退役程序总账、批 A spec 与实施计划落档"
```

- [ ] **Step 4: 确认基线可编译**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo build --workspace
```

Expected: 结束行 `Finished`，无 error。首次全量编译较慢（新缓存目录）。

---

### Task 1: 退役 decay 全链，调度器无 chat 判据改看嵌入器

删 `decay.rs`、存储契约的 `stale_memories` 与 `adjust_confidence`、三个配置键与启动校验、调度分派臂。两个天数键删除后，「无 chat 时是否进循环」的判据换成 `lt.has_embedder()`（spec §3.4）。

**Files:**
- Delete: `crates/lingtai-dream/src/decay.rs`、`crates/lingtai-dream/tests/decay.rs`
- Modify: `crates/lingtai-dream/src/lib.rs`（`:12` 表行、`:21-24` `PASS_ORDER`、`:77`、`:91-93`、`:109-120` 锁测试）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:507-529`、`crates/lingtai-store/src/views.rs:169-183`
- Modify: `crates/lingtai-store/src/sqlite/memories.rs:790-836`、`crates/lingtai-store/src/pg/memories.rs:799-853`
- Modify: `crates/lingtai-store/src/sqlite/backend_bridge.rs:432-450`、`crates/lingtai-store/src/pg/backend_bridge.rs:278-290`
- Modify（测试替身）: `crates/lingtai-memory/tests/hybrid.rs:4780-4800`、`crates/lingtai-mcp/tests/direct.rs:1464-1490`、`crates/lingtai-graph/tests/graph_hits.rs:1164-1185`
- Modify（测试）: `crates/lingtai-store/src/sqlite/tests/queries.rs:127-330`、`crates/lingtai-store/src/dual_tests/memories.rs:411-560`
- Modify: `crates/lingtai-server/src/dream_sched.rs`、`crates/lingtai-server/src/config.rs`、`crates/lingtai-server/src/run.rs:17,446`、`crates/lingtai-server/src/config/tests.rs`
- Test: `crates/lingtai-server/tests/dream_sched.rs`

**Interfaces:**
- Consumes: `Lingtai::has_embedder(&self) -> bool`（`crates/lingtai-memory/src/facade.rs:514`，既有）。
- Produces: `PASS_ORDER` 十项（`quality` 留到任务 2）；store 契约不再有 `stale_memories` / `adjust_confidence`；`DreamCfg` 不再有 `decay_soft_days` / `decay_hard_days` / `decay_type_days`；`validate_decay_type_days` 删除。

行号是写 plan 时的位置，以符号名为准定位。

- [ ] **Step 1: 先把锁测试改成退役后的期望**

1. `crates/lingtai-dream/src/lib.rs` 的 `pass_order_tests`：

```rust
#[cfg(test)]
mod pass_order_tests {
    /// 变异锁：序本身即契约——防静默漂移（新增 pass 须同步此序与 dream_sched）
    #[test]
    fn pass_order_matches_sched_sequence() {
        assert_eq!(
            crate::PASS_ORDER,
            &[
                "encode", "audit", "upgrade", "merge", "profile", "feedback", "link", "entity",
                "promote", "quality",
            ]
        );
    }
}
```

2. `crates/lingtai-server/src/config/tests.rs` 的 `unknown_keys_are_rejected_in_every_section`：`sections` 数组里删掉 `"[dream.decay_type_days.episodic]",` 这一行；函数末尾「已删除的两键」那段后面追加：

```rust
    // 已退役的键：报错指名，存量配置照报错手删
    for src in [
        "[dream]\ndecay_soft_days = 90\n",
        "[dream]\ndecay_hard_days = 180\n",
        "[dream.decay_type_days.episodic]\nsoft_days = 30\n",
    ] {
        let err = toml::from_str::<ServeConfig>(src)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("unknown field"), "已退役键应被拒：{src:?} → {err}");
    }
```

3. `crates/lingtai-server/tests/dream_sched.rs`：
   - `dream_config_defaults_and_parse`：注释「默认 3600 / "default" / 20 / 2000 / 1000 / 90 / 180」去掉末尾的 `/ 90 / 180`；删掉 4 行 `assert_eq!(cfg.dream.decay_soft_days, …)` / `decay_hard_days`；删掉「衰减级键」那一整段（`let cfg: ServeConfig = toml::from_str("[dream]\ndecay_soft_days = 30\n")` 到断言 `(0, 0)`）。
   - 删掉 `dream_scheduler_runs_decay_without_chat` 整个测试，原位换成下面两例：

```rust
/// 无 chat 且无嵌入器：调度器无事可做——开场单次提示后任务即完成，不进
/// 循环（LLM 五级跳过，链接级离不开嵌入器）。
#[tokio::test]
async fn dream_scheduler_skips_without_chat_and_embedder() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = &state.lt;
    let _ = upsert_transcript(lt).await; // 有待编码内容：循环若启动，水位必动

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    let task = spawn_dream_scheduler(state.clone(), &cfg);

    let deadline = Instant::now() + Duration::from_secs(10);
    while !task.is_finished() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(task.is_finished(), "10s 内调度任务应已完成（未进循环）");
    assert!(
        lt.store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_none(),
        "未进循环：不写编码水位"
    );
}

/// 无 chat 但嵌入器在场：循环照常启动（链接级的规则边需要产出），LLM
/// 五级仍跳过（不写水位）。
#[tokio::test]
async fn dream_scheduler_runs_without_chat_when_embedder_present() {
    use lingtai_llm::EmbedCfg;
    use lingtai_search::vector::Embedder;

    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = &state.lt;
    let _ = upsert_transcript(lt).await;
    // presence-only：构造只解析 URL、不联网；本轮无候选，不会真的调用
    lt.set_embedder(Some(
        Embedder::new(&EmbedCfg {
            base_url: "http://127.0.0.1:9".into(),
            model: "test-embed-model".into(),
            api_key: None,
            dims: None,
            query_prefix: None,
        })
        .unwrap(),
    ));
    assert!(lt.has_embedder());

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    let task = spawn_dream_scheduler(state.clone(), &cfg);

    // 首个 tick 立即触发：1.2s 内循环至少跑过一轮而任务未完成
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!task.is_finished(), "嵌入器在场：循环应持续运行");
    assert!(
        lt.store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_none(),
        "无 llm.chat 时 LLM 五级必须保持跳过"
    );
    task.abort();
}
```

   - 文件头注释第 2 行改成：`//! → tick 后 dream_state 水位落库；无 llm.chat 且无嵌入器 → 单次跳过、不写水位。`
   - `dream_scheduler_zero_secs_is_off`：删掉「一条超龄 active episodic」那条记忆的造数与回拨 `created_at` 的整块（从注释到含 `UPDATE memories SET created_at` 的花括号块），以及结尾断言 `"schedule_secs=0：衰减级不得运行"` 的 `assert_eq!`；注释「只开编码级（audit/upgrade/merge/decay/profile 全关」改成「只开编码级（audit/upgrade/merge/profile 全关」。

- [ ] **Step 2: 跑测试确认是红的**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-dream --lib pass_order
cargo test -p lingtai-server --lib unknown_keys_are_rejected
cargo test -p lingtai-server --test dream_sched dream_scheduler_skips_without_chat_and_embedder
```

Expected: 前两条 FAIL（`PASS_ORDER` 仍是十一项；已退役键仍被接受）；第三条 FAIL（现行为是无 chat 也进循环跑衰减，任务不会完成）。`dream_scheduler_runs_without_chat_when_embedder_present` 此时已 PASS，不必等它红。

- [ ] **Step 3: 删提炼库的 decay**

- `git rm crates/lingtai-dream/src/decay.rs crates/lingtai-dream/tests/decay.rs`
- `crates/lingtai-dream/src/lib.rs`：删 `pub mod decay;`、`pub use decay::{ … };` 整块、头表格里 `| decay | [`decay_pass`] | …` 一行；`PASS_ORDER` 去掉 `"decay"`（即 Step 1 的十项形态，以 `cargo fmt` 的折行为准）。

- [ ] **Step 4: 删存储契约的两个方法**

每个方法都是「文档注释 + 签名」或「文档注释 + 整个函数」，按名定位整块删：

| 文件 | 删 |
|---|---|
| `crates/lingtai-store/src/backend/trait_def.rs` | `stale_memories`、`adjust_confidence` 两个方法（含各自的 `///` 注释） |
| `crates/lingtai-store/src/views.rs` | `adjust_confidence`、`stale_memories` 两个视图方法 |
| `crates/lingtai-store/src/sqlite/memories.rs` | `stale_memories`、`adjust_confidence` 两个函数 |
| `crates/lingtai-store/src/pg/memories.rs` | 同上两个函数 |
| `crates/lingtai-store/src/sqlite/backend_bridge.rs` | 两个转发 |
| `crates/lingtai-store/src/pg/backend_bridge.rs` | 两个转发 |
| `crates/lingtai-memory/tests/hybrid.rs` | 两个转发 |
| `crates/lingtai-mcp/tests/direct.rs` | 两个转发 |
| `crates/lingtai-graph/tests/graph_hits.rs` | 两个转发 |
| `crates/lingtai-store/src/sqlite/tests/queries.rs` | `stale_memories_filters_types_statuses_age_and_orders`、`adjust_confidence_direct_writes_without_snapshot` 两例 |
| `crates/lingtai-store/src/dual_tests/memories.rs` | 同名两例（两后端矩阵各一份，在同一函数内） |

- [ ] **Step 5: 改调度器**

`crates/lingtai-server/src/dream_sched.rs`：

1. `DreamLoop` 删三个字段 `decay_soft_days`、`decay_hard_days`、`decay_type_days`；`spawn_dream_scheduler_with_chat_slot` 里对应的 `let decay_… = cfg.dream.…;` 四行（含上面的注释）、启动 info 日志里的 `decay_soft_days,` / `decay_hard_days,` 两行、`Some(DreamLoop { … })` 里的三行；`dream_tick` 解构里的三行。
2. `feedback_cfg` 捕获处注释「（cfg 是借用，块内直引即逃逸——decay 同款纪律）」改成「（cfg 是借用，块内直引即逃逸——`auto_invalidate` 同款纪律）」。
3. 删 `"decay" => { … }` 整个分派臂和 `fn decay_touched`（含文档注释）。
4. `feedback` 臂注释首句「反馈隔离级（第 11 pass）：decay 后同轮（纯规则无 LLM——与 decay 同类；rejected_floor=0 缺省关时…」改成「反馈隔离级：profile 后同轮（纯规则无 LLM；rejected_floor=0 缺省关时…」；`link` 臂注释「链接级（第七位）：decay 之后收尾」改成「链接级：feedback 之后收尾」。
5. 循环尾注释里「门外套跑五级（decay/feedback/link/entity/promote）无门」改成「门外套跑四级（feedback/link/entity/promote）无门」。
6. 无 chat 判据：把 `if !chat_present { … }` 整块换成

```rust
            let chat_present = chats_now(&chats).main.is_some();
            if !chat_present {
                // 无 chat 时只有链接级的规则边还需要产出，而它离不开嵌入器
                // ——两者都不在场即无事可做，单次提示后不进循环
                if !lt.has_embedder() {
                    tracing::warn!(
                        schedule_secs,
                        "dream 跳过：未配置 llm.chat 且无嵌入器（单次提示；配置后保存模型接入设置即生效）"
                    );
                    return None;
                }
                tracing::warn!(
                    schedule_secs,
                    "dream LLM 五级跳过：未配置 llm.chat；链接级降级纯规则边、照常运行\
                     （单次提示；配置后保存模型接入设置即生效）"
                );
            }
```

（`lt` 在其后的 `Some(DreamLoop { … })` 里才被移动，此处借用合法。）

7. 内嵌测试 `dispatch_lock_tests::dream_dispatch_sequence_locked_to_pass_order` 的 `DreamLoop { … }` 夹具里删 `decay_soft_days: 0,`、`decay_hard_days: 0,`、`decay_type_days: Default::default(),` 三行；其注释「开关全零（decay 两参 0 整级关、feedback floor 0 关」改成「开关全零（feedback floor 0 关」。

模块头文档与 `spawn_dream_scheduler` 的文档里的 decay 措辞，在任务 2 末尾整段替换（两任务同分支连做）。

- [ ] **Step 6: 删配置键与启动校验**

`crates/lingtai-server/src/config.rs`：

1. 删 `validate_decay_type_days` 整个函数（含 `///` 文档注释）。
2. `DreamCfg` 的结构体文档里，从「；衰减级接 `decay_soft_days`/`decay_hard_days`」到「未配置 `llm.chat` 时也照常运行）。」删去，`归并级）；` 直接接 `接 \`redact\``；同一段「decay 无 LLM 不接」改成「纯规则级不接」。
3. 删 `decay_soft_days`、`decay_hard_days`、`decay_type_days` 三个字段（各带 `///` 注释）。
4. `impl Default for DreamCfg` 删 `decay_soft_days: 90,`、`decay_hard_days: 180,`、`decay_type_days: Default::default(),` 三行。

`crates/lingtai-server/src/run.rs`：`use crate::config::{ … }` 里去掉 `validate_decay_type_days`，删 `validate_decay_type_days(&cfg)?;` 一行。

`crates/lingtai-server/src/config/tests.rs`：删 `decay_type_days_whitelist` 整个测试；键清单守卫里删 `"dream.decay_soft_days",`、`"dream.decay_hard_days",` 两行。

- [ ] **Step 7: 跑受影响的测试**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-dream
cargo test -p lingtai-store
cargo test -p lingtai-memory --test hybrid
cargo test -p lingtai-mcp --test direct
cargo test -p lingtai-graph --test graph_hits
cargo test -p lingtai-server --lib
cargo test -p lingtai-server --test dream_sched
```

Expected: 各套 `test result: ok`，Step 1 的三处红转绿。裸 `cargo test` 下 PG / AGE 真库用例因环境变量未设而 skip-warn，属正常；全量口径在任务 6。

- [ ] **Step 8: lint**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Expected: clippy 无任何输出、退出码 0；fmt --check 无 diff。若有 unused（夹具、`use`）告警，删掉对应项后重跑。

- [ ] **Step 9: 提交**

```bash
cd /private/tmp/lt-occam-a-wt
git add -A
git commit -m "refactor(dream): 退役 decay pass——删模块、存储契约两方法与配置三键；调度器无 chat 判据改看嵌入器"
```

---

### Task 2: 退役 quality 全链，dream 收为九 pass

删 `quality.rs`、它的专用抽样方法 `random_active_by_type`（仓内只有 quality 在用）、配置键 `quality_sample`、调度分派臂；把调度器与提炼库的文档口径收成九 pass。

**Files:**
- Delete: `crates/lingtai-dream/src/quality.rs`、`crates/lingtai-dream/tests/quality.rs`
- Modify: `crates/lingtai-dream/src/lib.rs`（头文档、`PASS_ORDER`、`:85`、`:102-104`、锁测试）
- Modify: `random_active_by_type` 的全部面：`crates/lingtai-store/src/backend/trait_def.rs:496-500`、`src/views.rs:314-323`、`src/sqlite/memories.rs:744-768`、`src/pg/memories.rs:758-783`、`src/sqlite/backend_bridge.rs:421-426`、`src/pg/backend_bridge.rs:270-272`、`src/dual_tests/memories.rs:1418-1470`；三处测试替身 `crates/lingtai-memory/tests/hybrid.rs:4768-4775`、`crates/lingtai-mcp/tests/direct.rs:1445-1456`、`crates/lingtai-graph/tests/graph_hits.rs:1152-1159`
- Modify: `crates/lingtai-server/src/dream_sched.rs`、`crates/lingtai-server/src/config.rs:432-435,1181`、`crates/lingtai-server/src/config/tests.rs`

**Interfaces:**
- Produces: `PASS_ORDER` 九项；store 契约不再有 `random_active_by_type`；`DreamCfg` 不再有 `quality_sample`。

- [ ] **Step 1: 先把锁测试改成九 pass**

1. `crates/lingtai-dream/src/lib.rs` 的锁测试期望：

```rust
        assert_eq!(
            crate::PASS_ORDER,
            &[
                "encode", "audit", "upgrade", "merge", "profile", "feedback", "link", "entity",
                "promote",
            ]
        );
```

2. `crates/lingtai-server/src/config/tests.rs` 任务 1 加的已退役键循环里，追加一项 `"[dream]\nquality_sample = 5\n",`。

- [ ] **Step 2: 跑测试确认是红的**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-dream --lib pass_order
cargo test -p lingtai-server --lib unknown_keys_are_rejected
```

Expected: 两条都 FAIL（`PASS_ORDER` 仍十项；`quality_sample` 仍被接受）。

- [ ] **Step 3: 删 quality**

- `git rm crates/lingtai-dream/src/quality.rs crates/lingtai-dream/tests/quality.rs`
- `crates/lingtai-dream/src/lib.rs`：删 `pub mod quality;`、`pub use quality::{ … };` 整块；`PASS_ORDER` 去掉 `"quality"`（九项，以 `cargo fmt` 折行为准）；第 1 行「L2 离线提炼十 pass」改「九 pass」。
- `random_active_by_type`：按名整块删——trait 方法（含 `///` 注释）、`views.rs` 视图方法、sqlite 与 pg 两个实现、两个 `backend_bridge` 转发、三处测试替身的转发、`dual_tests/memories.rs` 的 `random_active_by_type_filters_type_status_and_limit`（含文档注释）。
- `crates/lingtai-server/src/dream_sched.rs`：删 `DreamLoop.quality_sample` 字段、`let quality_sample = cfg.dream.quality_sample;`（连同上面两行注释）、info 日志里的 `quality_sample,`、`Some(DreamLoop { … })` 里的 `quality_sample,`、`dream_tick` 解构里的 `quality_sample,`、`"quality" => { … }` 整个分派臂、夹具里的 `quality_sample: 0,`。
- `crates/lingtai-server/src/config.rs`：删 `quality_sample` 字段（含 `///` 注释）与缺省值一行。
- `crates/lingtai-server/src/config/tests.rs`：键清单守卫里删 `"dream.quality_sample",`。

- [ ] **Step 4: 调度器文档口径收成九 pass**

`crates/lingtai-server/src/dream_sched.rs` 文件头（第 1 行到 `use std::sync::Arc;` 之前的整段 `//!` 文档）替换为：

```rust
//! dream 调度器：周期触发编码级
//! [`lingtai_dream::encode_pass`]、纠错级 [`fn@lingtai_dream::audit_pass`]、
//! 升级级 [`lingtai_dream::upgrade_pass`]、归并级
//! [`lingtai_dream::merge_pass`]、画像级 [`lingtai_dream::profile_pass`]、
//! 反馈级 [`lingtai_dream::feedback::feedback_pass`]、链接级
//! [`lingtai_dream::link_pass`]、实体级 [`lingtai_dream::entity_pass`]
//!（水位后新 active 记忆的 LLM 三元组抽取 + 规范化合并落
//! entities/entity_relations；enabled 缺省关）与晋升级
//! [`lingtai_dream::promote_pass`]（L1 personal→project 晋升 +
//! L2 project→team 泛化；encode → audit → upgrade → merge → profile →
//! feedback → link → entity → promote 同轮先后执行，序单点权威 =
//! [`lingtai_dream::PASS_ORDER`]（分派面表驱动消费该表——零硬编码
//! 调用序，dream 改序 serve 自动跟随）；另 encode 每条新记忆入库后
//! 挂 on-write 横向对账钩子——`audit_on_write` 缺省开，encode_pass 内
//! 逐条调用，计数并入 encode 轮日志/事件；audit 无水位、每轮独立抽查
//! `audit_sample` 条；upgrade 无水位、每轮取最近 `upgrade_scan` 条
//! active episodic 窗口；merge 无水位、每轮取最近 `merge_scan` 条
//! active 记忆窗口；profile 逐 owner、以 dream_state
//! `pf:o:<owner>` 输入水位稳态跳过（输入未动零重送）。
//!
//! 稳态安静：merge 的 near_miss 对（`nm:`）与被否决对（`mj:`）、
//! upgrade 的 false 簇（`ug:`）均记忆化进 dream_state——成员未变的轮次
//! 整对/整簇剔除，全零报告不落事件、不出 info 日志，零重送 LLM。
//! 画像输入水位未动的轮次整级安静跳过。晋升级全零轮（无候选/
//! `promote_scan = 0`）与 skip 态不出 info 日志。
//!
//! 降级铁则：未配置 `llm.chat`（或配置非法）→ LLM 五级（encode/audit/
//! upgrade/merge/profile）跳过；此时只有链接级的规则边还需要产出，而它
//! 离不开嵌入器——**无 chat 且无 embedder 则调度器单次 warn 后直接
//! 返回**（进程生命周期内配置不变，不进入循环，绝不刷屏）。链接级无
//! chat 也照跑：chat 缺席降级纯规则边（weight 0.5），embedder 缺席整体
//! skip（pass 内单次 warn，稳态安静）。实体级与晋升级在 `enabled =
//! false`（缺省）或 chat 缺席时 pass 内部自 skip（`skipped_reason =
//! "disabled"` / `"no chat"`，不出 info 日志），接线在 `if let
//! Some(chat)` 门外，开关自持。轮失败（ChatClient 整轮不可达）→ warn，
//! encode 水位不动，下一 tick 重试同一批；audit/upgrade/merge 无状态，
//! 下轮重新独立抽样/重扫窗口；profile 输入水位只在归纳落定后推进
//! （失败轮下轮重试同输入）；promote 无状态（防重走指针 + memo），
//! 失败轮下轮重扫同一窗口。
```

`spawn_dream_scheduler` 的 rustdoc 只改最后一行：原文「/// 无 `llm.chat` 时只跑衰减级（两级全 0 则整体不 spawn——单次 warn）。」改成

```rust
/// 无 `llm.chat` 时须有 embedder 才进循环（只剩链接级的规则边可跑）；两者皆无
/// 则不 spawn——单次 warn。
```

`dream_tick` 的 rustdoc 与其上方注释块：「十 pass 同轮序执行」改「九 pass」；「十 pass 调用序表驱动」改「九 pass」；「门外套跑四级（feedback/link/entity/promote）无门」保持任务 1 的写法。

- [ ] **Step 5: 跑测试与 lint**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-dream
cargo test -p lingtai-store
cargo test -p lingtai-memory --test hybrid
cargo test -p lingtai-mcp --test direct
cargo test -p lingtai-graph --test graph_hits
cargo test -p lingtai-server --lib
cargo test -p lingtai-server --test dream_sched
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Expected: 全部 `test result: ok`；clippy 退出码 0。

- [ ] **Step 6: 提交**

```bash
cd /private/tmp/lt-occam-a-wt
git add -A
git commit -m "refactor(dream): 退役 quality pass——删模块、专用抽样方法与配置键，dream 收为九 pass"
```

---

### Task 3: stats 的 dream 段退役两键恒 null，前端随动

六键不动，但 `decay` / `quality` 不再从 events 回放。否则存量部署会把退役前最后一份报告永远显示在统计页上（spec §3.3）。

**Files:**
- Modify: `crates/lingtai-server/src/api/mod.rs:502-549`
- Modify: `crates/lingtai-dream/src/lib.rs:26-29`（事件常量的文档）
- Modify（测试）: `crates/lingtai-server/tests/serve.rs:3316-3326,3384`、`crates/lingtai-cli/tests/bin_e2e.rs:687`
- Modify: `crates/lingtai-server/static/js/stats.js:24-25,74,81,88,276,339`、`crates/lingtai-server/static/js/i18n.js:212,1246,1235`

**Interfaces:**
- Consumes: `lt.store.latest_event_payloads(&kinds) -> Vec<(String, Option<serde_json::Value>)>`（既有）。
- Produces: `GET /api/stats` 的 `dream.decay`、`dream.quality` 恒为 null。

- [ ] **Step 1: 先改测试**

`crates/lingtai-server/tests/serve.rs` 的 `stats_endpoint_counts_dream_replay_and_tail`：保留造数里那条 `EVENT_DREAM_DECAY` 事件（它现在的作用是证明「有存量事件也不回放」），把断言

```rust
    assert_eq!(
        v["dream"]["decay"],
        serde_json::json!({"soft_decayed": 1, "hard_proposed": 0, "skipped_floor": 2}),
    );
```

换成

```rust
    // decay 已退役：存量事件仍在表里，但不再回放——恒 null
    assert!(
        v["dream"]["decay"].is_null(),
        "退役键不得回放存量事件：{}",
        v["dream"]["decay"]
    );
    assert!(v["dream"]["quality"].is_null());
```

同文件 `stats_dream_section_stays_six_keys_with_link_events` 的文档注释「dream 段恒六键（encode/audit/upgrade/merge/decay/quality——quality」后补一句「；decay / quality 已退役、恒 null」。`crates/lingtai-cli/tests/bin_e2e.rs:687` 的注释「冻结口径 encode/audit/upgrade/merge/decay」改成「冻结六键 encode/audit/upgrade/merge/decay/quality（后两键已退役、恒 null）」。

- [ ] **Step 2: 跑测试确认是红的**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-server --test serve stats_endpoint_counts_dream_replay_and_tail
```

Expected: FAIL，消息「退役键不得回放存量事件」。

- [ ] **Step 3: 改 stats 组装**

`crates/lingtai-server/src/api/mod.rs`，`DREAM_EVENT_KINDS` 的文档与 `stats_view` 的开头两段改成：

```rust
/// dream 观测面的 events kind（dream 段从 events 表回放——单一事实源，
/// 不另存状态）。响应键取 kind 去 `dream.` 前缀；常量单源
/// `lingtai_dream`，勿手抄字面量。
const DREAM_EVENT_KINDS: [&str; 6] = [
    lingtai_dream::EVENT_DREAM_ENCODE,
    lingtai_dream::EVENT_DREAM_AUDIT,
    lingtai_dream::EVENT_DREAM_UPGRADE,
    lingtai_dream::EVENT_DREAM_MERGE,
    lingtai_dream::EVENT_DREAM_DECAY,
    lingtai_dream::EVENT_DREAM_QUALITY,
];

/// 六键里 pass 已退役的两类：键保留、恒 null，**不回放**——回放会让存量
/// 部署永远显示退役前的最后一份报告。
const DREAM_RETIRED_KINDS: [&str; 2] = [
    lingtai_dream::EVENT_DREAM_DECAY,
    lingtai_dream::EVENT_DREAM_QUALITY,
];
```

```rust
    let counts = lt.store.stats_counts().await?;
    // 只回放在役的四类；退役两类不进查询，落段时取不到即 null
    let replayed: Vec<&str> = DREAM_EVENT_KINDS
        .iter()
        .copied()
        .filter(|k| !DREAM_RETIRED_KINDS.contains(k))
        .collect();
    let kinds: Vec<String> = replayed.iter().map(|s| s.to_string()).collect();
    let payloads = lt.store.latest_event_payloads(&kinds).await?;
    let mut by_kind: std::collections::HashMap<&str, Option<serde_json::Value>> =
        replayed.iter().copied().zip(payloads.into_iter().map(|(_, p)| p)).collect();
    let dream = DREAM_EVENT_KINDS
        .iter()
        .map(|kind| (&kind["dream.".len()..], by_kind.remove(*kind).flatten()))
        .collect();
```

`stats_view` 的 rustdoc「dream 五级最新 payload 回放」改成「dream 段在役四类最新 payload 回放（退役两类恒 null）」。`crates/lingtai-dream/src/lib.rs` 事件常量块的 rustdoc 改成：

```rust
/// dream pass 的落库事件 kind（值 = events 表 wire 契约，落库与消费面一律
/// 引常量勿手抄字面量；常量序 = 定义序非执行序）。`EVENT_DREAM_DECAY` 与
/// `EVENT_DREAM_QUALITY` 的 pass 已退役，常量留给存量事件与只读目录。
```

- [ ] **Step 4: 跑测试**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-server --test serve stats_
cargo test -p lingtai-server --test prospective rest_stats
cargo test -p lingtai-cli --test bin_e2e
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Expected: 全部 `test result: ok`（六键守卫两例仍绿——键数不变）；clippy 退出码 0。

- [ ] **Step 5: 前端**

`crates/lingtai-server/static/js/stats.js`：

1. `PASS_NAME` 去掉 `decay` 项：

```js
const PASS_NAME = { encode: t("stat.pass.encode"), audit: t("stat.pass.audit"),
  upgrade: t("stat.pass.upgrade"), merge: t("stat.pass.merge") };
```

2. `payloadErrCount` 删掉扫 `strata` 的那一行，注释同步：

```js
// 错误事件判定：顶层计数键（encode/audit/entity 族）+ 嵌套子对象
// （promote l1/l2——嵌套键同清单扫描）
const payloadErrCount = (p) => {
  if (!p || typeof p !== "object") return 0;
  let n = 0;
  const scan = (o) => { for (const k of ERR_PAYLOAD_KEYS) { const v = o?.[k]; if (typeof v === "number") n += v; } };
  scan(p);
  for (const sub of [p.l1, p.l2]) scan(sub);
  return n;
};
```

上方那段说明里的「顶层 + promote l1/l2 / quality strata 嵌套子对象」改成「顶层 + promote l1/l2 嵌套子对象」。
3. dream 卡计数：`+ " / 5"` 改成 `+ " / 4"`。
4. 摘要键表删掉 `decay: ["expired"],` 一行。

`crates/lingtai-server/static/js/i18n.js`：删 `"stat.pass.decay": "衰减",` 与 `"stat.pass.decay": "Decay",` 两行；`"stat.dream.title": "dream pipelines (5)"` 改成 `"dream pipelines (4)"`。`stat.inval.by_decay` 两键不动。

- [ ] **Step 6: 提交**

```bash
cd /private/tmp/lt-occam-a-wt
git add -A
git commit -m "fix(server): stats dream 段退役两键恒 null 不再回放；统计卡计数与前端文案随动"
```

---

### Task 4: 注释口径清理，事件目录与审计白名单标注历史只读

生产代码里以 decay / quality 为参照的措辞改成自述；保留的两常量、两条目录项、两项白名单加一句标注。只动注释与测试夹具里的键名。

**Files:**
- Modify: `crates/lingtai-dream/src/{feedback.rs,audit_pass.rs,link.rs,entity.rs,redact.rs,cross_check.rs,lib.rs}`
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:26-36,485`、`src/sqlite/compliance.rs:408`、`src/pg/compliance.rs:423`
- Modify（测试夹具与注释）: `crates/lingtai-store/src/sqlite/tests/export_purge.rs:776,809,845`、`src/dual_tests/compliance.rs:1020,1077,1103`
- Modify: `crates/lingtai-server/src/api/kind_catalog.rs:296-298,326-328`、`crates/lingtai-server/src/api/audit.rs`、`crates/lingtai-server/src/governance.rs:39-41`

- [ ] **Step 1: 提炼库注释**

| 文件:行 | 现文里的片段 | 改成 |
|---|---|---|
| `feedback.rs:13` | `——状态过滤天然幂等，与 decay 硬提议同款）` | `——状态过滤天然幂等）` |
| `feedback.rs:19` | `decay 同口径）` | 删去这个括注，上一行行尾的标点收成完整句 |
| `feedback.rs:33` | `（decay_cursor 同模式）` | 删去括注 |
| `feedback.rs:36` | `（decay candidate 同模式）` | 删去括注 |
| `feedback.rs:158` | `——整条跳过（decay already_proposed 同款）。` | `——整条跳过。` |
| `feedback.rs:240` | `（稳态安静，decay 同教义）` | `（稳态安静）` |
| `link.rs:616` | `（enc:o:/pf:o:/decay_cursor）` | `（enc:o:/pf:o:/feedback_cursor）` |
| `entity.rs:944` | `lk:o:/decay_cursor/ug:` | `lk:o:/feedback_cursor/ug:` |
| `redact.rs:18` | `//! decay 级纯规则无 LLM，不接。` | 删行；上一行若以 `；` 收尾则改 `。` |
| `cross_check.rs:46` | `conflict 状态保留给 new_suspect 与 decay` 及其续行的「硬提议」 | `conflict 状态保留给 new_suspect 与 audit 的 unverifiable 兜底` |
| `audit_pass.rs:8` | `unverifiable 兜底与 decay 硬` 及续行 | `unverifiable 兜底` |
| `audit_pass.rs:243` | `conflict 状态保留给 unverifiable 与 decay 硬提议` | `conflict 状态保留给 unverifiable` |
| `audit_pass.rs:353-356` | 两处以「decay 硬提议」「decay already_proposed」为参照的括注 | 删去括注，句子收尾 |

- [ ] **Step 2: 存储层注释与夹具**

- `trait_def.rs` `get_memory_as_of` 的 rustdoc 末句「盲区：confidence 的 decay 软级直写不进链；last_accessed_at 排除出语义（快照偶然值如实带回）」改成「盲区：last_accessed_at 排除出语义（快照偶然值如实带回）」。
- `trait_def.rs:485`「非 per-owner 族（decay_cursor 等全局键、记忆 id 键族）」改成「非 per-owner 族（全局游标键如 feedback_cursor、历史遗留的 decay_cursor、记忆 id 键族）」；`sqlite/compliance.rs:408` 与 `pg/compliance.rs:423` 的同名注释同样改。
- 测试夹具：`export_purge.rs` 与 `dual_tests/compliance.rs` 里 `"decay_cursor"` / `("decay_cursor", "01ABC")` 的键名改成 `"feedback_cursor"`（它是现存的全局游标键，语义等价），对应文档注释里的「decay_cursor 全局游标」改成「feedback_cursor 全局游标」。

- [ ] **Step 3: 保留面的标注**

- `crates/lingtai-dream/src/lib.rs`：`EVENT_DREAM_DECAY` 与 `EVENT_DREAM_QUALITY` 各加一行行内注释 `// pass 已退役：常量留给存量事件与只读目录`。
- `crates/lingtai-server/src/api/kind_catalog.rs` 的两条目录项（`kind: lingtai_dream::EVENT_DREAM_DECAY`、`…_QUALITY`）前各加一行注释：`// pass 已退役：目录项保留，旧事件靠它取标题`。
- `crates/lingtai-server/src/api/audit.rs` 的 `AUDIT_KINDS` 里两项前加同一句注释（数组元素间注释）。
- `crates/lingtai-server/src/governance.rs:39-41`：「true 时 decay 硬级…」那段注释改成只剩 feedback：`true 时 feedback 隔离直通 Archived（落款前缀不变，否决抑制照常）`。

- [ ] **Step 4: 跑相关测试与 lint**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-store
cargo test -p lingtai-server --lib
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Expected: `test result: ok`；夹具改名后 purge 用例两后端各一份仍绿。

- [ ] **Step 5: 提交**

```bash
cd /private/tmp/lt-occam-a-wt
git add -A
git commit -m "chore: 退役后的注释口径清理；事件目录与审计白名单标注历史只读"
```

---

### Task 5: 示例配置与文档滚动

**Files:**
- Modify: `config.example.toml`、`config.server.example.toml`
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`、`docs/api.md`、`docs/api.zh-CN.md`、`docs/configuration.md`、`docs/configuration.zh-CN.md`、`docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`、`docs/testing.md`、`docs/testing.zh-CN.md`、`docs/recipes/llm-tiered-config.md`
- 只复扫不改: `docs/milestones.md`、`docs/milestones.zh-CN.md`（历史条目不动；本批条目合并后加）
- Modify: `CLAUDE.md`、`README.md`、`README.zh-CN.md`、`docs/specs/README.md`

- [ ] **Step 1: 示例配置**

两个文件各删：`quality_sample = …`、`decay_soft_days = …`、`decay_hard_days = …` 三行及其后续的续行注释（缩进对齐的 `# …` 说明行，直到下一个键或空行）；`# [dream.decay_type_days]` 起的整段注释示例（到下一个空行前的最后一行 `# …`）。
`auto_invalidate` 的注释里「decay 硬提议/feedback 隔离直通 Archived」改成「feedback 隔离直通 Archived」，「缺省 false = decay 硬提议/feedback 隔离落 conflict 进人审」改成「缺省 false = feedback 隔离落 conflict 进人审」。

- [ ] **Step 2: 样例严格解析的守卫**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
cargo test -p lingtai-server --lib repo_config_samples_parse_strictly
```

Expected: `test result: ok`（样例键名与删后的结构体对得上）。

- [ ] **Step 3: 文档——先取行清单**

```bash
cd /private/tmp/lt-occam-a-wt
grep -nE "decay|quality_sample|quality pass|quality audit|eleven pass|eleven passes" docs/architecture.md docs/api.md docs/configuration.md docs/frozen-contracts.md docs/testing.md CLAUDE.md README.md docs/recipes/llm-tiered-config.md
grep -nE "decay|quality_sample|质量分层|质量审计|十一 pass|十一个 pass|衰减" docs/architecture.zh-CN.md docs/api.zh-CN.md docs/configuration.zh-CN.md docs/frozen-contracts.zh-CN.md docs/testing.zh-CN.md README.zh-CN.md
```

中文版逐条对照英文版同位置处理（同一表格的同一行、同一个小节）。处置口径：

**历史不改写**（只加标注）：`docs/milestones.md` / `.zh-CN.md` 里 M8、quality audit、decay type days 三行历史条目原文不动；`docs/testing.md:125` / `.zh-CN.md` 的 quality 行为门读数前加「**历史读数（该 pass 已于奥卡姆批 A 退役）**」；`docs/architecture.md` 已知边界里「the quality audit's `stale` criterion reads weak…」一条与「`feedback_net`-weighted decay / FSRS」小节，各加一句「decay / quality pass 已退役，本条留作历史」。

**architecture.md（英文；中文版对照）**

| 行 | 处置 |
|---|---|
| 40 | `eleven passes (11 pass functions incl. the read-only quality audit + the cross_check hook built into encode)` → `nine passes (9 pass functions incl. the cross_check hook built into encode)` |
| 52 | pass 列举里删 `decay,` |
| 250-254、286 | 模块树注释：文件清单与 pass 清单里删 `decay` / `quality`，`eleven passes` → `nine passes`；树形框按原宽度重新对齐 |
| 504 | 键族清单里删 `decay_cursor,` |
| 728 | `from active, decay hard proposals (180d unvisited and confidence<0.2) and the audit-unverifiable fallback push entries to **conflict**` → `from active, the audit-unverifiable fallback and feedback quarantines push entries to **conflict**` |
| 732 | 删整条「user/feedback types never enter decay…」 |
| 737 | 括注改成 `(the last_accessed_at exclusion / clock-rollback ordering)` |
| 1123、1188 | `eleven passes` → `nine passes` |
| 1129 | 执行序删 `decay →` 与 `→ quality`；括注改成 `(9 pass functions + **cross_check**: an on-write hook built into encode, not an independent pass slot)` |
| 1130 | `decay is pure rules and runs as usual;` → `with no embedder either, the scheduler does not start at all (one warn, no loop);` |
| 1151、1181、1186 | 删 `decay`、`quality` 三个表行 |
| 1166 | 「human quality control narrows to…」一条：删两处 `decay hard proposals`、`decay candidate: \`` 前缀示例；`routes the two DELETE-class flags` → `routes the feedback-quarantine flag`；「pre-existing `already_proposed` semantics, extended to the feedback pass」→「the feedback pass's own `already_proposed` semantics」 |
| 1198、1203-1205 | 删四个参数表行 |
| 1246 | 删该行里以 decay 为参照的从句 |
| 1268-1272、1314-1316 | 删「**decay** — confidence aging.」与「**quality** — the stratified quality audit…」两个小节（含其下条目） |
| 1340 | 括注改成 `(encode/audit/upgrade/merge/decay/quality — frozen; `decay` and `quality` are retired and stay `null`, no longer replayed from events)`，其后「each taking the **latest** event payload of that kind」改成「the four live ones each taking the **latest** event payload of that kind」 |
| 1343 | `invalidation` 段说明保留；`by_decay` 后加 `(historical only — the pass is retired)` |
| 1346 | 删「`quality_sample` at 0 (the default) keeps the quality pass a no-op and 」 |
| 1411-1412 | 加历史标注（见上） |
| 1442 | `decay_cursor` → `feedback_cursor`（或并列「legacy `decay_cursor`」） |
| 1532 | 删「confidence's decay soft level writes bypass the version chain…」这条边界，后续序号前移 |

**api.md（英文；中文版对照）**

| 行 | 处置 |
|---|---|
| 131 | as-of 边界里「① decay's `confidence × 0.9` direct writes do not enter the version chain…」整条删，后续序号前移 |
| 302 | `dream segment frozen at six keys: encode/audit/upgrade/merge/decay/quality` 后加「— `decay` and `quality` are retired and always `null`」 |

**configuration.md（英文；中文版对照）**

| 行 | 处置 |
|---|---|
| 223、226-228 | 删四个键表行 |
| 261 | `routes the decay hard-tier proposals and the feedback-quarantine flips` → `routes the feedback-quarantine flips` |
| 421 | 降级表行首列「`[llm.chat]` absent and both `dream.decay_soft_days` / `dream.decay_hard_days` at 0」改成「`[llm.chat]` absent and no embedder」，行内说明同步 |
| 432 | `decay/feedback proposals land in Conflict` → `feedback-quarantine proposals land in Conflict` |
| 444 | 「Removed keys」段追加四个退役键（见下） |

**frozen-contracts.md（英文；中文版对照）**

第 50 行第 2 条末尾追加：`Since the Occam batch A (2026-12) `decay` and `quality` are retired: both keys stay in the segment and are always `null` (no longer replayed from events).`

**testing.md（英文；中文版对照）**

- 125 行：加历史标注（见上）。
- 525 行：`12 dedicated dream test files (eleven passes; …)` → `10 dedicated dream test files (nine passes; …)`。

**milestones.md（英文；中文版对照）**

历史条目原文不动（M8、quality audit、decay type days 三行都在）。本批自己的条目要等合并后才有落点提交号，在收口记档里加（见任务 6 Step 6）；本任务只确认历史行没被改写。

**configuration.md 第 444 行的「Removed keys」段（中文版第 444 行「已移除键」）**：在清单末尾追加 `dream.decay_soft_days` / `dream.decay_hard_days` / `dream.decay_type_days` / `dream.quality_sample`，并注明「retired with the dream decay / quality passes」。

**入口与 CLAUDE.md**

| 文件:行 | 处置 |
|---|---|
| `CLAUDE.md:56` | `L2 离线提炼十一 pass` → `九 pass` |
| `CLAUDE.md:80` | `十一 pass` → `九 pass` |
| `README.md:15` | `eleven passes` → `nine passes` |
| `README.zh-CN.md:15` | `十一 pass 提炼` → `九 pass 提炼` |
| `README.zh-CN.md:135` | `dream 十一 pass 三张图` → `dream 九 pass 三张图` |
| `docs/recipes/llm-tiered-config.md:55` | `每小时一轮十一 pass` → `每小时一轮九 pass` |
| `docs/specs/README.md` | 批 A 一行的状态改成「实施中」 |

- [ ] **Step 4: 复扫**

```bash
cd /private/tmp/lt-occam-a-wt
grep -rnE "十一 pass|十一个 pass|11 pass|eleven pass|eleven passes" CLAUDE.md README.md README.zh-CN.md docs/*.md docs/recipes/*.md | grep -v "docs/archive\|docs/milestones\|docs/specs"
```

Expected: 无输出（里程碑索引与 spec 记档里的历史措辞除外）。

- [ ] **Step 5: 提交**

```bash
cd /private/tmp/lt-occam-a-wt
git add -A
git commit -m "docs: 批 A 文档滚动——示例配置、板块双语、README 与里程碑"
```

---

### Task 6: 全量门、浏览器级验证与终扫

**Files:** 无新增；本任务只跑验证，红了回对应任务修。

- [ ] **Step 1: 确认测试容器活着**

```bash
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
docker --context colima-dev ps --format '{{.Names}}\t{{.Status}}'
```

Expected: 能看到 `lingtai-pg17-all`。LDAP 容器 `lingtai-openldap-test` 非常驻，按 `environments/ldap/README.md` 起一个再跑（跑完 down）。

- [ ] **Step 2: 全量门（串行，后台跑）**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
export LINGTAI_TEST_ALL_LOG=/tmp/lt-occam-a-test-all.log
scripts/test-all.sh
```

Expected: 日志尾行 `== test-all EXIT rc=0 ==`，四段全过。跑前确认机器上没有别的全量在跑、同一 PG 实例上没有并行的评测。

- [ ] **Step 3: 浏览器级验证（改了 `static/`）**

```bash
cd /private/tmp/lt-occam-a-wt
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam-a-target
scripts/ui-verify.sh --build
```

Expected: 退出码 0，两形态各套件全绿；退出码 3 表示工具链缺失（跳过），此时要明确报告「未跑」，不能当通过。另在浏览器里人工看一眼统计页：dream 卡显示 `n / 4`，运行明细里没有「衰减」行。

- [ ] **Step 4: 终扫**

```bash
cd /private/tmp/lt-occam-a-wt
grep -rnE "decay_pass|DecayReport|DecayThresholds|TypeDecayDays|DECAY_CURSOR_KEY|stale_memories|adjust_confidence|quality_pass|quality_sample|QUALITY_|QualityReport|StratumCounters|random_active_by_type|validate_decay_type_days|decay_soft_days|decay_hard_days|decay_type_days" crates/ config*.toml integrations/ scripts/ CLAUDE.md README.md README.zh-CN.md docs/*.md docs/recipes/
grep -rnE "decay|quality" crates/*/src crates/*/tests --include="*.rs" | grep -v "EVENT_DREAM_DECAY\|EVENT_DREAM_QUALITY\|dream\.decay\|dream\.quality"
```

Expected: 第一条无输出（`docs/specs/` 记档不在扫描面内）。第二条只剩这些有意保留的位置：`api/dream.rs` 的 `invalidation` 段（`by_decay`、`"decay candidate: "` 前缀）、`api/audit.rs` 白名单两项、`api/kind_catalog.rs` 两条目录项、`lingtai-dream/src/lib.rs` 两常量、`crates/lingtai-cli/src/cli/commands/eval/` 的 `encode_quality` 模块（与本批无关）、`governance.rs` / `trait_def.rs` 注释里的「历史遗留的 decay_cursor」、以及 `EVENT_DREAM_DECAY` 相关的 `kind: lingtai_dream::…` 目录项行。出现别的命中就回对应任务清掉。

- [ ] **Step 5: 汇报**

向用户报告：全量门读数（测试数 / 失败数）、浏览器级读数或「未跑」、终扫余项清单。不合并、不推送。

- [ ] **Step 6: 收口记档（合并之后、等用户发话再做）**

合并时才有落点提交号，下列三件那时一起做，各自一个 docs 提交：

1. `docs/milestones.md` 与 `docs/milestones.zh-CN.md` 的最新批次表各加一行本批条目，落点列填合并提交号。
2. 批 A spec §八滚进 `.superpowers/sdd/2026-12-12-occam-a-retire-inert/progress.md` 的终态裁决段。
3. 总账 `docs/specs/2026-12-12-occam-program.md` §六的批 A 状态改成「已合入」，`docs/specs/README.md` 的批 A 一行同步。
