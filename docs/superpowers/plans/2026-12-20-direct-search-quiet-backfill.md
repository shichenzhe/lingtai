# Direct `memory_search` Quiet Backfill Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 直连形态 `memory_search` 回填命中行时改走静默读，去掉与引擎命中回写重复的那次同步写——检索回表冗余响读的最后半边。

**Architecture:** `crates/lingtai-mcp/src/direct.rs` 的 `search_as` 把回填循环抽成 `DirectBackend::hit_dtos`（逐 id 经契约已有的 `get_quiet`，行不在场跳过）。与批 N 九级给 REST `/api/search` 做的 `hit_rows` 同口径：单元用例不经引擎证「回填是静默读」，源码标记守逐调用位，端到端用例只锁正向（回写仍落库）。读权门在检索的行级视图里，回填静默化不改变可见性。

**Tech Stack:** Rust（edition 2024）、tokio、tempfile；既有测试夹具 `Lingtai::open` / `DirectBackend::with_defaults`。

**Spec:** `docs/specs/2026-12-20-direct-search-quiet-backfill.md`

## Global Constraints

- 注释与文档用中文（沿仓库现状），技术术语与代码标识符保持原文；rustdoc ≤3 行（是什么 + 非显然为什么）。
- 生产代码里不写逐命中的响读字面串 `self.get(&hit.id)`（源码标记断言按文本守；注释里也别写这个串）。
- wire 零变化：不改 `MemoryDto`、不改工具签名、不改配置键、不做迁移。
- 不动读权门、不动检索排序、不碰网关形态（`crates/lingtai-mcp/src/rest.rs`）与 `source_view` 的下钻响读。
- 测试测行为不测私有细节；新用例先红后绿。
- 提交信息中文；`git -C <检出>`、不设 `GIT_DIR`；每次提交后核对分支、父提交与 status。
- 全量门 `scripts/test-all.sh`（`--all-targets` 口径）与变异核验在最终代码尖端上取读数；跑前确认没有别的全量在共用 PG 测试库。

---

### Task 1: 直连回填抽成 `hit_dtos`（静默读）+ 三条用例

**Files:**
- Modify: `crates/lingtai-mcp/src/direct.rs:25`（import）、`:549–555`（`search_as` 的回填）、`:109–354`（`impl DirectBackend` 固有块末尾、`my_teams_of` 之后——新方法 `hit_dtos`）、文件末尾（新测试模块）
- Create: `crates/lingtai-mcp/tests/search_recency.rs`

**Interfaces:**
- Consumes: `MemoryBackend::get_quiet`（批 N 八级加，`direct.rs:632`）、`lingtai_store::backend::SearchHit`（字段全 pub：`id` / `score` / `snippet` / `explain` / `sources`）、`Lingtai::set_status(id, status, actor, reason)`。
- Produces: `DirectBackend::hit_dtos(&self, hits: &[SearchHit]) -> anyhow::Result<Vec<MemoryDto>>`（私有固有方法，只有 `search_as` 调用）。

- [ ] **Step 1: 写单元用例与源码标记断言（红）**

在 `crates/lingtai-mcp/src/direct.rs` 末尾（`mod ctor_tests` 之后）追加：

```rust
#[cfg(test)]
mod hit_dtos_tests {
    use super::DirectBackend;
    use lingtai_memory::Lingtai;
    use lingtai_store::backend::SearchHit;
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
    use std::sync::Arc;

    fn seed(body: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: body.into(),
            confidence: 0.6,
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

    /// 回填是静默读：不经引擎、直接喂命中——取行后两行的 `last_accessed_at`
    /// 仍为空（访问时刻只由引擎的命中回写写）；不在场的行跳过、顺序同命中序。
    #[tokio::test]
    async fn hit_dtos_backfill_is_a_quiet_read() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let ra = lt.add(seed("连接经常耗尽的问题排查汇总")).await.unwrap();
        let rb = lt.add(seed("另一条只用来验顺序的记忆正文")).await.unwrap();
        let backend = DirectBackend::with_defaults(Arc::clone(&lt));
        for id in [&ra.id, &rb.id] {
            let row = lt.store.get_memory_quiet(id).await.unwrap().unwrap();
            assert_eq!(row.last_accessed_at, None, "夹具自证：回填之前访问时刻为空：{id}");
        }
        let hit = |id: &str| SearchHit {
            id: id.to_string(),
            score: 0.0,
            snippet: String::new(),
            explain: None,
            sources: vec![],
        };
        let hits = vec![hit("01missing0000000000000000000"), hit(&ra.id), hit(&rb.id)];

        let out = backend.hit_dtos(&hits).await.unwrap();
        assert_eq!(
            out.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            vec![ra.id.as_str(), rb.id.as_str()],
            "不在场的行跳过，顺序同命中序"
        );
        // 全部不在场 → 空集（索引里还挂着、底账已抹掉的命中不炸请求）
        assert!(
            backend
                .hit_dtos(&[hit("01missing0000000000000000000")])
                .await
                .unwrap()
                .is_empty(),
            "全部不在场 → 空集"
        );
        for id in [&ra.id, &rb.id] {
            let fresh = lt.store.get_memory_quiet(id).await.unwrap().unwrap();
            assert_eq!(fresh.last_accessed_at, None, "回填不写访问时刻：{id}");
        }
    }

    /// 检索回填经 `hit_dtos`：第一个测试模块之前的源码里不再出现逐命中的响读，
    /// `search_as` 恰经 `self.hit_dtos(&hits)` 回填一次（逐调用位守卫，与 REST 面
    /// `api/search.rs` 的同款断言对称）。
    #[test]
    fn search_as_backfill_goes_through_hit_dtos() {
        let src = include_str!("direct.rs");
        let handler_src = src.split("\n#[cfg(test)]\n").next().unwrap();
        assert!(
            !handler_src.contains("self.get(&hit.id)"),
            "检索回填不得走响读 self.get——改走 hit_dtos（静默读）"
        );
        assert_eq!(
            handler_src.matches("self.hit_dtos(&hits)").count(),
            1,
            "search_as 恰经 hit_dtos 回填一次"
        );
    }
}
```

新建 `crates/lingtai-mcp/tests/search_recency.rs`：

```rust
//! 直连形态检索命中的访问时刻：`search_as` 回填之后，命中行的 `last_accessed_at`
//! 在时间预算内被写上（引擎的异步命中回写）——直连面上访问时刻只剩这一条来源。

use std::sync::Arc;
use std::time::{Duration, Instant};

use lingtai_mcp::{DirectBackend, MemoryAddRequest, MemoryBackend};
use lingtai_memory::Lingtai;
use lingtai_types::model::MemoryStatus;

/// 只锁正向：回写与请求返回之间没有先后保证，所以不断言「请求刚返回时还没写」。
/// 检索之前先断言访问时刻为空——没有这条前置，等待循环在回写失效时一步不入、照样转绿。
#[tokio::test]
async fn direct_search_hit_access_time_is_written_back_asynchronously() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = DirectBackend::with_defaults(Arc::clone(&lt));
    let added = backend
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: "直连命中回写用例的目标记忆正文：网关限流排查记录".into(),
            title: None,
            scope: Some("personal:default".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    // pending 行默认不可见——置 active 才进检索面
    lt.set_status(
        &added.id,
        MemoryStatus::Active,
        "tester",
        "search_recency fixture",
    )
    .await
    .unwrap();
    assert!(
        lt.store
            .get_memory_quiet(&added.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
            .is_none(),
        "检索之前访问时刻应为空"
    );

    // q = 网关限流
    let resp = backend.search("网关限流", None, None).await.unwrap();
    assert!(
        resp.hits.iter().any(|h| h.id == added.id),
        "夹具自证：该行在命中里"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while lt
        .store
        .get_memory_quiet(&added.id)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at
        .is_none()
    {
        assert!(
            Instant::now() < deadline,
            "命中回写应在时间预算内落库（10 秒）"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
```

- [ ] **Step 2: 跑用例确认是红的**

Run: `cd /private/tmp/lt-n10-wt && CARGO_TARGET_DIR=/private/tmp/lt-n10-target cargo test -p lingtai-mcp --lib hit_dtos`
Expected: 编译失败（`hit_dtos` 不存在：E0599）。

- [ ] **Step 3: 实现**

`direct.rs:25` 的 import 加 `SearchHit`：

```rust
use lingtai_store::backend::{Event, MemoryOrder, ScopeView, SearchHit};
```

`search_as` 里把回填循环（`// 命中后逐 id 经 get 回填 Dto（顺带刷新 last_accessed_at）` 起六行）换成：

```rust
        // 命中后逐 id 静默读回填 Dto（命中行的访问时刻只由引擎的命中回写写——
        // 与 REST `/api/search` 的 `hit_rows` 同口径；读权门在检索的行级视图里）
        let out = self.hit_dtos(&hits).await?;
```

加在既有的 `impl DirectBackend { … }` 固有块（`:109–354`，`gated_target` / `add_extracted` / `my_teams_of` 所在块）的末尾、`my_teams_of` 之后：

```rust
    /// 检索命中行的回填：逐 id 静默读（[`MemoryBackend::get_quiet`]），行不在场
    /// 跳过、顺序同命中序——回填不再对命中行多写一次访问时刻。
    async fn hit_dtos(&self, hits: &[SearchHit]) -> Result<Vec<MemoryDto>> {
        let mut out = Vec::with_capacity(hits.len());
        for hit in hits {
            if let Some(dto) = self.get_quiet(&hit.id).await? {
                out.push(dto);
            }
        }
        Ok(out)
    }
```

- [ ] **Step 4: 跑用例确认是绿的**

Run: `cd /private/tmp/lt-n10-wt && CARGO_TARGET_DIR=/private/tmp/lt-n10-target cargo test -p lingtai-mcp --lib hit_dtos && CARGO_TARGET_DIR=/private/tmp/lt-n10-target cargo test -p lingtai-mcp --test search_recency`
Expected: 单元 1 passed；标记 1 passed；端到端 1 passed。

- [ ] **Step 5: fmt、clippy、定向回归**

Run: `cd /private/tmp/lt-n10-wt && cargo fmt --all && cargo fmt --all -- --check && CARGO_TARGET_DIR=/private/tmp/lt-n10-target cargo clippy --workspace --all-targets -- -D warnings && CARGO_TARGET_DIR=/private/tmp/lt-n10-target cargo test -p lingtai-mcp`
Expected: 全部通过（mcp 包全部测试目标，含既有的 `tests/direct.rs`）。

- [ ] **Step 6: 提交**

```bash
git -C /private/tmp/lt-n10-wt add crates/lingtai-mcp/src/direct.rs crates/lingtai-mcp/tests/search_recency.rs
git -C /private/tmp/lt-n10-wt commit -F /tmp/lt-n10-ctrl/msg-1.txt
```

> 执行期加强（Ruling R-10-3，2026-12-20）：Step 1 的源码标记用例在实现后加强——按两个检索入口（`search` / `search_as`）与回填函数 `hit_dtos` 的函数体守「零 `.get(` 调用位」（`method_body` 帮助函数），REST 面 `crates/lingtai-server/src/api/search.rs` 的同款断言一并对齐（测试模块之前零 `.get(`）；上面代码块里的断言是初版，现行形态以代码与规格 §二 第 2 条为准（账本 R-10-3）。

---

### Task 2: 文档两语与规格随动

**Files:**
- Modify: `docs/architecture.md:1583`、`docs/architecture.zh-CN.md:1499`（「谁写 `last_accessed_at`」）
- Modify: `docs/api.md:572`、`docs/api.zh-CN.md:573`（MCP `memory_search` 的 scope 说明行后补一句）
- Modify: `docs/frozen-contracts.md`（第 18 条之后加第 19 条）、`docs/frozen-contracts.zh-CN.md:43`（同）
- Modify: `docs/specs/2026-12-19-authz-before-side-effects.md:116`（§七 第 1 条标已闭合）、`docs/specs/2026-12-20-recency-creation-anchor.md:154`（§七 第 6 条标已闭合）
- Modify: `docs/milestones.md`、`docs/milestones.zh-CN.md`（新行，插在批 N 九级那行之后）、`docs/specs/README.md`（新行）
- Modify: `docs/specs/2026-12-20-direct-search-quiet-backfill.md`（§五 门与审查链、§六 后续账、状态行）、`docs/testing.md` / `docs/testing.zh-CN.md`（全量标准校准句——收口脚本落）

**Interfaces:** 无代码接口；读数（门、变异）在 Task 3 取得后由收口脚本写进文档。

- [ ] **Step 1: 替换脚本落文档（dry → 写盘）**——每个锚点恰好命中一次才写；`/tmp/lt-n10-ctrl/patch/docs.py [--dry]`。
- [ ] **Step 2: 表格列数与两语对称检查**——`table_check.py`；architecture / api / frozen-contracts 两语改动的条目数对称。
- [ ] **Step 3: 提交**——`git -C /private/tmp/lt-n10-wt commit -F /tmp/lt-n10-ctrl/msg-2.txt`。

---

### Task 3: 门与收口

- [ ] **Step 1: 变异四条**（独立检出 `/private/tmp/lt-n10-mut`，缓存 `/private/tmp/lt-n10-target-mut`）：回填改回响读 / `search_as` 绕过 `hit_dtos` / 行不在场改成报错 / 顺序反转——各由点名用例杀。
- [ ] **Step 2: 全量门**（最终代码尖端；先查 PG 测试库空闲）：`scripts/test-all.sh` 四段 ALL PASS；较上一校准净增 3 例、测试目标 +1。
- [ ] **Step 3: 收口**——testing 校准句、规格 §五 / §六、里程碑、索引状态；账本与记忆更新；停在合并确认点。
