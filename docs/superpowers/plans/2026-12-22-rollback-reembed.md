# 批 N 十六级：内容回退后向量随之重算 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `MemoryService::rollback` 在 title / body 随快照回退时重嵌向量——回滚后的行按还原后的内容参与语义检索（此前向量停在回退前内容，直到下次回填）。

**Architecture:** 判定与调用都落在领域层 `MemoryService::rollback`：`rollback_memory` 成功后，拿事务之前的静读取 `before` 与回滚后的行比 title / body 原值（与 PATCH 的 `reembed` 逐字同口径），变了就经 `WriteHooks::embed_memory` 重嵌；失败只 `warn`、回滚照常成功。store 契约、`WriteHooks` 端口、REST wire、审计事件 payload 都不动。证据三层：领域层双后端矩阵（SQLite / PG 同一断言集）、REST 用例、真嵌入模型的行为门 G1；外加逐条注明杀点的变异核验。

**Tech Stack:** Rust（axum / tokio / sqlx / rusqlite / wiremock）。

**Spec:** `docs/specs/2026-12-22-rollback-reembed.md`（设计与边界以它为准；本计划是它的实施论证）

## Global Constraints

- 判定口径与 PATCH 的 `reembed`（`crates/lingtai-server/src/api/memories.rs`，`merged.body != old.body || merged.title != old.title`）逐字相同：回滚前后行的 title / body 任一不同才重嵌；纯状态回退（归档行恢复、pending ↔ active）不调嵌入端点。
- 嵌入失败只 `tracing::warn!`、回滚照常成功；日志句 `re-embed after rollback failed; vector stale until next backfill`。
- 顺序：`rollback_memory` 成功 →（内容变了）重嵌 → `sync_index` → 旁路落 `memories.rolled_back`；审计事件 payload 恰四键（`memory_id` / `version_no` / `from_status` / `to_status`）不变。
- 重嵌走静默读：回滚与重嵌全程不触 `last_accessed_at`。
- 不动：store 契约（`rollback_memory` 签名与两后端实现）、`WriteHooks` 端口、REST 端点的 wire、Web UI、配置键、迁移。
- 两后端等价：判定与调用在领域层，向量写入走各后端既有的 `upsert_vector`；矩阵用例逐行断言带后端名。
- 注释：rustdoc ≤3 行（是什么 + 非显然为什么）；不写里程碑编号考古注释；中文。
- 每条重命令显式带 `CARGO_TARGET_DIR=/private/tmp/lt-n16-target`（变异检出用 `/private/tmp/lt-n16-target-mut`）；git 一律 `git -C /private/tmp/lt-n16-wt`。PG 测试 DSN 只放本机不入库的文件，不进任何提交物。
- 门只在分支尖端跑一遍；合并（`--ff-only`）之后不重跑——合并树与分支尖端同树即采纳（仓库主人 2026-12-22 的指示）。accept-m3 照跑、浏览器级不跑（本批不动 `static/` 与 UI 路由）。
- 与用户交流、提交信息、文档、代码注释均用中文；技术术语与代码标识符保持原文。

---


### Task 1: 回滚后内容变了就重嵌（`MemoryService::rollback`）+ 领域层双后端矩阵

**Files:**
- Create: `crates/lingtai-memory/tests/rollback_reembed.rs`（双后端矩阵三条）
- Modify: `crates/lingtai-memory/src/service.rs`（`MemoryService::rollback`——重嵌块 + rustdoc）
- Modify: `crates/lingtai-memory/src/facade.rs`（`Lingtai::rollback` 的 rustdoc）
- Test: `crates/lingtai-memory/tests/rollback_reembed.rs`

**Interfaces:**
- Consumes: 既有端口，签名都不变——`WriteHooks::embed_memory(&self, id: &str) -> Result<()>`（`crates/lingtai-memory/src/hooks.rs`；门面实现转 `SearchEngine::embed_memory`：静默取行 → `embed_text` → 嵌入 → `upsert_vector`，embedder 缺席空转 `Ok(())`）、`store.memories().get_memory_quiet(id)`、`store.memories().rollback_memory(id, version_no, actor)`
- Produces: 行为（签名不变）——`MemoryService::rollback` 返回 `Ok(mem)` 之前，回滚前后行的 title / body 任一不同的话该行向量已按回退后的内容重算；嵌入失败只 `warn`。Task 2 的 REST 用例只依赖这条行为。

- [ ] **Step 1: 写领域层失败用例**（新文件，整份；矩阵夹具 = `lingtai_store::test_support::harness()` + `Lingtai::open_with_backend` + wiremock 的嵌入端点替身——先记入参、后按 `fail` 判失败；期望向量字面可算，不走被测代码）

**`crates/lingtai-memory/tests/rollback_reembed.rs`（提交 `f1cc32d4`，逐字）**

```rust
//! 内容回退后向量随之重算（规格 2026-12-22-rollback-reembed §四）：双后端等价
//! 矩阵（SQLite / PG 同一断言集）。回滚后 title / body 变了 → 嵌入端点恰被调
//! 一次、入参是回退后的嵌入文本、库内向量换成它的；纯状态回退不调；嵌入失败
//! 只告警、回滚照常成功；没配 embedder 空转。逐行断言带后端名，红了直接看得出
//! 是哪一臂。
use lingtai_llm::EmbedCfg;
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK;
use lingtai_search::vector::Embedder;
use lingtai_store::backend::StoreBackend;
use lingtai_store::test_support::harness;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Respond, ResponseTemplate};

fn embedder_for(base: &str) -> Embedder {
    Embedder::new(&EmbedCfg {
        base_url: base.to_string(),
        model: "test-embed-model".to_string(),
        api_key: None,
        dims: None,
        query_prefix: None,
    })
    .unwrap()
}

/// 文本 → 二维向量（两端点夹具与断言共用同一函数——期望值字面可算，不依赖
/// 被测代码）：字节和与字符数各取模后落在 0.25–0.75 之间。
fn text_vector(text: &str) -> [f32; 2] {
    let sum: u32 = text.bytes().map(u32::from).sum();
    let len = text.chars().count() as u32;
    [
        0.25 + (sum % 128) as f32 / 255.0,
        0.25 + (len % 128) as f32 / 255.0,
    ]
}

/// 「按文本算向量」的嵌入端点：按 [`text_vector`] 应答，并按调用顺序记下每次
/// 嵌入的文本（失败臂也记）；`fail` 置真时回 500。
#[derive(Clone, Debug, Default)]
struct TextEmbeddings {
    texts: Arc<Mutex<Vec<String>>>,
    fail: Arc<AtomicBool>,
}

impl TextEmbeddings {
    fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.texts.lock().unwrap().clear();
    }

    fn set_fail(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }
}

impl Respond for TextEmbeddings {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        // 先记后判：失败臂也要留下「确实打了端点」的痕迹
        let text = request
            .body_json::<serde_json::Value>()
            .expect("嵌入请求体是 JSON")["input"][0]
            .as_str()
            .expect("嵌入请求的 input[0] 是字符串")
            .to_string();
        self.texts.lock().unwrap().push(text.clone());
        if self.fail.load(Ordering::SeqCst) {
            return ResponseTemplate::new(500);
        }
        ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": text_vector(&text)}]
        }))
    }
}

async fn mount() -> (MockServer, TextEmbeddings) {
    let server = MockServer::start().await;
    let emb = TextEmbeddings::default();
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(emb.clone())
        .mount(&server)
        .await;
    (server, emb)
}

const T1: (&str, &str) = ("标题甲", "正文甲：第一版的正文内容");
const T2: (&str, &str) = ("标题甲", "正文乙：改正文之后的第二版内容");
const T3: (&str, &str) = ("标题丙", "正文甲：第一版的正文内容");

fn mem((title, body): (&str, &str)) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:default".into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.5,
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

/// 嵌入文本（title + 空行 + body）——字面拼出，不走被测代码。
fn embed_text((title, body): (&str, &str)) -> String {
    format!("{title}\n\n{body}")
}

/// 该行库内的向量；没有向量行时返回空向量——缺行与错值落在同一条断言上
/// （红了直接看得到是哪一步、哪一臂）。
async fn vector_of(lt: &Lingtai, id: &str) -> Vec<f32> {
    lt.store
        .get_all_vectors()
        .await
        .unwrap()
        .into_iter()
        .find(|(v_id, _, _)| v_id == id)
        .map(|(_, _, v)| v)
        .unwrap_or_default()
}

/// 版本链上最新一条快照的版本号——「改动前那一刻」的状态就在它里面，回滚
/// 目标取它（版本链只在变更时追加，`lt` 的读面都是静默读）。
async fn last_snapshot(lt: &Lingtai, id: &str) -> i64 {
    lt.versions_of(id)
        .await
        .unwrap()
        .last()
        .map(|(n, ..)| *n)
        .expect("版本链至少一条快照")
}

/// 开一份带 embedder 的门面；返回的 TempDir 须先于 `lt` 绑定（后声明者先
/// 丢弃——库先关、目录后删）。
async fn open(
    b: &Arc<dyn StoreBackend>,
    embedder: Option<Embedder>,
) -> (tempfile::TempDir, Lingtai) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
        .await
        .unwrap();
    lt.set_embedder(embedder);
    (dir, lt)
}

/// 建行并按写路径的口径重嵌（REST save / PATCH 落库后内联重嵌）。
async fn write_embedded(lt: &Lingtai, id: Option<&str>, t: (&str, &str)) -> String {
    let id = match id {
        None => lt.add(mem(t)).await.unwrap().id,
        Some(id) => {
            lt.update(id, &mem(t), "human:hjx", "edit").await.unwrap();
            id.to_string()
        }
    };
    lt.embed_memory(&id).await.unwrap();
    id
}

/// 内容回退重嵌、纯状态回退不重嵌、全程不触访问时刻（矩阵：两后端同一断言集）。
#[tokio::test]
async fn rollback_reembeds_when_title_or_body_changes() {
    let h = harness().await;
    let (server, emb) = mount().await;
    // 夹具自检：三段嵌入文本的向量两两不同（断言靠它分辨「换成谁的向量」）
    let (v1, v2, v3) = (
        text_vector(&embed_text(T1)),
        text_vector(&embed_text(T2)),
        text_vector(&embed_text(T3)),
    );
    assert_ne!(v1, v2);
    assert_ne!(v1, v3);
    assert_ne!(v2, v3);
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        write_embedded(&lt, Some(&id), T2).await;
        assert_eq!(
            vector_of(&lt, &id).await,
            v2,
            "[{name}] 夹具前提：向量是改动后内容的"
        );

        // 正文回退（目标 = 改动前那一刻的版本号）：库内向量换成回退后文本
        // 的、嵌入端点恰被调一次且入参是回退后的嵌入文本
        let target = last_snapshot(&lt, &id).await;
        emb.clear();
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.body, T1.1, "[{name}] 正文已回退");
        assert_eq!(
            vector_of(&lt, &id).await,
            v1,
            "[{name}] 正文回退：库内向量换成回退后文本的向量"
        );
        assert_eq!(
            emb.texts(),
            [embed_text(T1)],
            "[{name}] 正文回退：嵌入端点恰被调一次，入参是回退后的嵌入文本"
        );

        // 标题回退：只改标题，再回滚到改动前
        write_embedded(&lt, Some(&id), T3).await;
        assert_eq!(
            vector_of(&lt, &id).await,
            v3,
            "[{name}] 夹具前提：只改标题也换了向量"
        );
        let target = last_snapshot(&lt, &id).await;
        emb.clear();
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.title.as_deref(), Some(T1.0), "[{name}] 标题已回退");
        assert_eq!(
            vector_of(&lt, &id).await,
            v1,
            "[{name}] 标题回退：向量换回 v1"
        );
        assert_eq!(emb.texts(), [embed_text(T1)], "[{name}] 标题回退：重嵌一次");

        // 纯状态回退（归档 → 回滚到归档前的快照）：内容没变，不调、向量不动
        lt.set_status(&id, MemoryStatus::Archived, "human:hjx", "人工归档")
            .await
            .unwrap();
        let target = last_snapshot(&lt, &id).await;
        emb.clear();
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.status, MemoryStatus::Active, "[{name}] 归档行已恢复");
        assert!(emb.texts().is_empty(), "[{name}] 纯状态回退：不重嵌");
        assert_eq!(
            vector_of(&lt, &id).await,
            v1,
            "[{name}] 纯状态回退：向量不动"
        );

        // 三次回滚里的读与重嵌都是维护性读：访问时刻始终为空
        assert_eq!(
            lt.store
                .get_memory_quiet(&id)
                .await
                .unwrap()
                .unwrap()
                .last_accessed_at,
            None,
            "[{name}] 回滚与重嵌不触 last_accessed_at"
        );
    }
}

/// 嵌入失败只告警：回滚照常成功、行内容已还原、`memories.rolled_back` 照落
/// 一条；向量仍是回退前的（留到下次回填）（矩阵）。
#[tokio::test]
async fn rollback_reembed_failure_warns_and_keeps_the_rollback() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        write_embedded(&lt, Some(&id), T2).await;
        let before = vector_of(&lt, &id).await;
        assert_eq!(before, text_vector(&embed_text(T2)), "[{name}] 夹具前提");

        emb.set_fail(true);
        emb.clear();
        let target = last_snapshot(&lt, &id).await;
        let out = lt
            .rollback(&id, target, "human:bob")
            .await
            .unwrap_or_else(|e| panic!("[{name}] 嵌入失败不得让回滚失败：{e:#}"));
        assert_eq!(out.body, T1.1, "[{name}] 回滚已持久：正文已回退");
        assert_eq!(
            emb.texts(),
            [embed_text(T1)],
            "[{name}] 失败臂确实打了嵌入端点（入参是回退后的文本）"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            before,
            "[{name}] 嵌入失败：向量仍是回退前的"
        );
        let evs = lt
            .store
            .list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10)
            .await
            .unwrap();
        assert_eq!(
            evs.len(),
            1,
            "[{name}] 审计事件照落一条（实得 {}）",
            evs.len()
        );
        emb.set_fail(false);

        // 端点恢复后不粘：再回退一次内容，向量照常跟上
        write_embedded(&lt, Some(&id), T2).await;
        emb.clear();
        let target = last_snapshot(&lt, &id).await;
        lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(T1)),
            "[{name}] 端点恢复后：重嵌照常"
        );
    }
}

/// 没配 embedder 的部署：内容回退空转——回滚成功、无向量行（矩阵）。
#[tokio::test]
async fn rollback_without_embedder_is_a_no_op() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, None).await;
        let id = lt.add(mem(T1)).await.unwrap().id;
        lt.update(&id, &mem(T2), "human:hjx", "edit").await.unwrap();
        let target = last_snapshot(&lt, &id).await;
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.body, T1.1, "[{name}] 回滚成功");
        assert!(
            lt.store.get_all_vectors().await.unwrap().is_empty(),
            "[{name}] 没配 embedder：全程无向量行"
        );
    }
}
```

- [ ] **Step 2: 跑用例，确认红在内容断言上**

Run:

```bash
cd /private/tmp/lt-n16-wt
set -a; source /tmp/lt-n16-ctrl/pg.env; set +a   # PG 测试 DSN——只在本机不入库的文件里，不进任何提交物
CARGO_TARGET_DIR=/private/tmp/lt-n16-target cargo test -p lingtai-memory --test rollback_reembed
```

Expected: 两条 FAILED、一条 ok（`rollback_without_embedder_is_a_no_op` 在基线上就过——它守的是「没配 embedder 不炸」）。读数 `t4-selfcheck-red-baseline.raw`（实现临时换回基线 `5c773b96` 的 `service.rs`、跑完 `git checkout --` 还原后取的）：

- `test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.19s`

| 位置 | 断言消息 | 左值 | 右值 |
|---|---|---|---|
| `lingtai-memory/tests/rollback_reembed.rs:201:9` | assertion `left == right` failed: [sqlite] 正文回退：库内向量换成回退后文本的向量 | `[0.6186274, 0.32843137]` | `[0.66176474, 0.31666666]` |
| `lingtai-memory/tests/rollback_reembed.rs:280:9` | assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本） | `[]` | `["标题甲\n\n正文甲：第一版的正文内容"]` |

- [ ] **Step 3: 实现**（`rollback_memory` 成功之后、`sync_index` 之前插入重嵌块；rustdoc 同步）

**`crates/lingtai-memory/src/service.rs`（提交 `f1cc32d4`，逐字）**

```rust
    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1），
    /// 成功后 title / body 回退了就重嵌向量（失败仅 warn）、同步索引并旁路落
    /// `memories.rolled_back`（失败语义与并发窗口见 docs/architecture.md）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        let before = self.store.memories().get_memory_quiet(id).await?;
        let mem = self
            .store
            .memories()
            .rollback_memory(id, version_no, actor)
            .await?;
        // 内容回退重嵌（对称落点：PATCH / edit 提案应用）：比回滚前后行的
        // title / body 原值——嵌入文本是它们的函数，原值相同即不必重算
        if before
            .as_ref()
            .is_none_or(|b| b.title != mem.title || b.body != mem.body)
            && let Err(e) = self.hooks.embed_memory(&mem.id).await
        {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "re-embed after rollback failed; vector stale until next backfill");
        }
        self.hooks.sync_index(&mem);
        self.audit_event(
            EVENT_MEMORIES_ROLLED_BACK,
            actor,
            serde_json::json!({
                "memory_id": mem.id,
                "version_no": version_no,
                "from_status": before.as_ref().map(|m| m.status.as_str()),
                "to_status": mem.status.as_str(),
            }),
        )
        .await;
        Ok(mem)
    }
```

- [ ] **Step 4: 跑用例，确认绿**（命令同 Step 2）

Expected: 读数 `t4-selfcheck-green.raw`（PG 臂在跑——`harness()` 的 PG 臂只在 `LINGTAI_TEST_PG_DSN` 已设时出现；裸跑没设环境变量时会静默跳过那一步，经 `scripts/test-all.sh` 跑时恒注入）：

- `test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.30s`

- [ ] **Step 5: 门面 rustdoc 随动**

**`crates/lingtai-memory/src/facade.rs`（提交 `f1cc32d4`，逐字）**

```rust
    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1），
    /// 成功后内容回退了就重嵌向量、同步索引并旁路落 `memories.rolled_back`
    /// 审计事件（深语义见 docs/architecture.md 的归档行一条）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        self.mem_svc().rollback(id, version_no, actor).await
    }
```

- [ ] **Step 6: fmt + clippy**

Run:

```bash
cd /private/tmp/lt-n16-wt
CARGO_TARGET_DIR=/private/tmp/lt-n16-target cargo fmt --all -- --check
CARGO_TARGET_DIR=/private/tmp/lt-n16-target cargo clippy --workspace --all-targets -- -D warnings
```

Expected: 两条都 rc=0（读数 `t4-clippy.raw`：`rc=0 fmt rc=0`；clippy 与 fmt 的 warning / error 行数 0）。首轮 clippy 在新测试文件里挑出过一处写法（`rollback_reembed.rs` 的 `map(|b| u32::from(b))` → `map(u32::from)`，读数 `t3-clippy-red.raw`）。

- [ ] **Step 7: 提交**

```bash
git -C /private/tmp/lt-n16-wt add crates/lingtai-memory/src/service.rs crates/lingtai-memory/src/facade.rs crates/lingtai-memory/tests/rollback_reembed.rs
git -C /private/tmp/lt-n16-wt commit -m "feat(memory): 内容回退后向量随之重算……"
```

- [ ] **Step 8: 控制者自查——断言顺序与缺行语义**（提交 `f1cc32d4`）

盘断言的可达性：Step 1 初版里「嵌入端点恰被调一次」排在「库内向量换成回退后文本的」之前，单点变异都先死在前者——本批最核心的那条断言在哪个后端上都独自到不了。改两处：① 正文回退与标题回退两步里，向量断言挪到调用记录之前；② `vector_of` 缺向量行时返回空向量、不再在辅助函数里 panic——缺行与错值落在同一条断言上，杀点就是那条断言所在的行（上面 Step 1 的代码块是改后形态）。改完重跑 Step 2 的红（读数即 Step 2 引的那份）与 Step 4 的绿。


---

### Task 2: REST 用例——`rollback_reembeds_changed_content_over_rest`

**Files:**
- Modify: `crates/lingtai-server/tests/serve.rs`（在 `没配 embedder：更新臂不重嵌…` 那条用例之后插入）
- Test: `crates/lingtai-server/tests/serve.rs`

**Interfaces:**
- Consumes: Task 1 的行为（`POST /api/memories/{id}/rollback/{version_no}` 的 wire 不变）；夹具 `state_with_embedder`（dims=2，**不自动审**——save 落 pending，用例里显式 `POST /status active`）、`add_memory_id` / `req_json` / `versions_of` / `json_body`
- Produces: 无（只加用例）

- [ ] **Step 1: 写失败用例**（端点替身按正文字节和 / 字符数算二维向量——三版正文两两不同；流程：save → 批准 → PATCH 第二版 → 回滚到最新快照 → 归档再回滚 → 端点 500 下 PATCH 第三版再回滚）

**`crates/lingtai-server/tests/serve.rs`（提交 `f1cc32d4`，逐字）**

```rust
/// 回滚后内容变了就重嵌（规格 2026-12-22-rollback-reembed §四）：save →
/// PATCH 之后回滚到改动前的快照——嵌入端点的末次入参是回退后的正文、库内
/// 向量换成它的；纯状态回退不调、向量不动；端点 500 时回滚仍 200（失败只
/// 告警），向量留在回退前的。
#[tokio::test]
async fn rollback_reembeds_changed_content_over_rest() {
    /// 「按正文算向量」并按调用顺序记下每次入参的嵌入端点（失败臂也记）；
    /// `fail` 置真时回 500。
    #[derive(Clone, Default)]
    struct RecordingEmbeddings {
        inputs: Arc<std::sync::Mutex<Vec<String>>>,
        fail: Arc<std::sync::atomic::AtomicBool>,
    }
    impl wiremock::Respond for RecordingEmbeddings {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let text = request
                .body_json::<serde_json::Value>()
                .expect("嵌入请求体是 JSON")["input"][0]
                .as_str()
                .expect("嵌入请求的 input[0] 是字符串")
                .to_string();
            self.inputs.lock().unwrap().push(text.clone());
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return ResponseTemplate::new(500);
            }
            // 二维向量 = 字节和 / 字符数各取模后落在 0.25–0.75 之间（三版正文两两不同）
            let sum: u32 = text.bytes().map(u32::from).sum();
            let n = text.chars().count() as u32;
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"index": 0, "embedding": [
                    0.25 + (sum % 128) as f32 / 255.0,
                    0.25 + (n % 128) as f32 / 255.0,
                ]}]
            }))
        }
    }
    impl RecordingEmbeddings {
        fn inputs(&self) -> Vec<String> {
            self.inputs.lock().unwrap().clone()
        }
        fn clear(&self) {
            self.inputs.lock().unwrap().clear();
        }
    }
    async fn vector_of(lt: &Lingtai, id: &str) -> Vec<f32> {
        lt.store
            .get_all_vectors()
            .await
            .unwrap()
            .into_iter()
            .find(|(v_id, _, _)| v_id == id)
            .map(|(_, _, v)| v)
            .unwrap_or_default()
    }
    /// 回滚到版本链上最新一条快照（= 改动前那一刻的状态）。
    async fn rollback_to_latest(
        app: &axum::Router,
        id: &str,
        actor: Option<&str>,
    ) -> axum::response::Response {
        let vs = versions_of(app, id).await;
        let target = vs.as_array().unwrap().last().unwrap()["version_no"]
            .as_i64()
            .unwrap();
        req_json(
            app,
            "POST",
            &format!("/api/memories/{id}/rollback/{target}"),
            "",
            actor,
        )
        .await
    }

    let server = MockServer::start().await;
    let emb = RecordingEmbeddings::default();
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(emb.clone())
        .mount(&server)
        .await;
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    let id = add_memory_id(&app, r#"{"type":"episodic","body":"第一版正文内容"}"#).await;
    assert_eq!(
        emb.inputs(),
        ["第一版正文内容"],
        "夹具前提：save 落库后内联重嵌"
    );
    let first = vector_of(&lt, &id).await;
    // 这份夹具不自动审（没注入自动审策略）：save 落 pending，先显式批准
    // （v1 = 建行时的待审快照）
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具前提：批准成功");

    // PATCH 改正文 → 重嵌（既有行为，夹具前提）
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"第二版正文内容"}"#,
        Some("human:editor"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        emb.inputs(),
        ["第一版正文内容", "第二版正文内容"],
        "夹具前提：PATCH 改了正文就重嵌"
    );
    let patched = vector_of(&lt, &id).await;
    assert_ne!(patched, first, "夹具前提：两版正文的向量不同");
    assert_eq!(
        versions_of(&app, &id).await.as_array().unwrap().len(),
        2,
        "夹具前提：建行待审快照 v1 + 改动前快照 v2"
    );

    // 回滚到改动前的快照：末次入参是回退后的正文、库内向量换回第一版的
    let resp = rollback_to_latest(&app, &id, Some("human:reviewer")).await;
    assert_eq!(resp.status(), StatusCode::OK, "回滚成功");
    assert_eq!(json_body(resp).await["body"], "第一版正文内容");
    assert_eq!(
        emb.inputs().last(),
        Some(&"第一版正文内容".to_string()),
        "回滚后重嵌的入参是回退后的正文"
    );
    assert_eq!(vector_of(&lt, &id).await, first, "库内向量换回第一版的");

    // 纯状态回退（归档 → 回滚到归档前的快照）：内容没变，不调、向量不动
    req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"archived"}"#,
        None,
    )
    .await;
    emb.clear();
    let resp = rollback_to_latest(&app, &id, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["status"], "active", "归档行已恢复");
    assert!(emb.inputs().is_empty(), "纯状态回退：不重嵌");
    assert_eq!(vector_of(&lt, &id).await, first, "纯状态回退：向量不动");

    // 端点 500：PATCH 与回滚都不因嵌入失败而失败，向量留在库里现有的那一条
    emb.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"第三版正文内容"}"#,
        Some("human:editor"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "PATCH 不因嵌入失败而失败");
    emb.clear();
    let resp = rollback_to_latest(&app, &id, Some("human:reviewer")).await;
    assert_eq!(resp.status(), StatusCode::OK, "回滚不因嵌入失败而失败");
    assert_eq!(json_body(resp).await["body"], "第一版正文内容");
    assert_eq!(
        emb.inputs().last(),
        Some(&"第一版正文内容".to_string()),
        "失败臂确实打了嵌入端点"
    );
    assert_eq!(vector_of(&lt, &id).await, first, "嵌入失败：向量不动");
    server.verify().await;
}
```

- [ ] **Step 2: 跑用例，确认红在「回滚后重嵌的入参」上**

Run:

```bash
cd /private/tmp/lt-n16-wt
set -a; source /tmp/lt-n16-ctrl/pg.env; set +a   # PG 测试 DSN——只在本机不入库的文件里，不进任何提交物
CARGO_TARGET_DIR=/private/tmp/lt-n16-target cargo test -p lingtai-server --test serve rollback_reembed
```

Expected: FAILED（读数 `t4-selfcheck-red-baseline.raw` 的 REST 段——实现临时换回基线时取的）：

- `test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 106 filtered out; finished in 1.05s`

| 位置 | 断言消息 | 左值 | 右值 |
|---|---|---|---|
| `lingtai-server/tests/serve.rs:3220:5` | assertion `left == right` failed: 回滚后重嵌的入参是回退后的正文 | `Some("第二版正文内容")` | `Some("第一版正文内容")` |

- [ ] **Step 3: 跑用例，确认绿**（命令同 Step 2；实现已在 Task 1）

Expected: 读数 `t4-selfcheck-green.raw`：

- `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 106 filtered out; finished in 1.09s`

- [ ] **Step 4: 提交**

```bash
git -C /private/tmp/lt-n16-wt add crates/lingtai-server/tests/serve.rs
git -C /private/tmp/lt-n16-wt commit -m "test(server): REST 面加一条 rollback_reembeds_changed_content_over_rest……"
```

---

### Task 3: 文档随动（两语）

**Files:**
- Modify: `docs/api.zh-CN.md` / `docs/api.md`（回滚的路由行 + 「版本与回滚」段各一句）
- Modify: `docs/architecture.zh-CN.md` / `docs/architecture.md`（已知边界句：回滚不再属于「不重嵌向量」）
- Modify: `docs/deployment.zh-CN.md` / `docs/deployment.md`（升级须知一条）
- Modify: `CLAUDE.md`（关键结构决策的回滚条补一句）
- Modify: `docs/specs/2026-12-22-rollback-reembed.md`（§一-7 订正；里程碑两语行与 testing 两语校准句在收口笔补）

- [ ] **Step 1: 逐处落笔**（下列 markdown 块逐字是 HEAD 文档行里的片段——落笔后看词级差异，别只核锚点）

```markdown
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ | 回滚到第 N 号快照（落 `memories.rolled_back` 审计事件；title / body 随快照回退时重嵌向量） |
```

```markdown
title / body 随快照回退时，回滚成功后内联重嵌向量（2026-12-22 起——与 PATCH 同口径：比较回滚前后行的 title / body，纯状态回退不调；嵌入失败只 warn、回滚照常成功，向量留到下次回填；重嵌走静默读，不触 `last_accessed_at`）。
```

```markdown
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ | roll the row back to snapshot N (emits `memories.rolled_back`; re-embeds when title / body revert) |
```

```markdown
When title / body revert with the snapshot, the rollback re-embeds the vector inline after it succeeds (since 2026-12-22 — the PATCH rule: the row's title and body before and after are compared, a status-only rollback makes no call; an embedding failure only warns and the rollback still succeeds, the vector staying until the next backfill; the re-embed is a quiet read and does not feed `last_accessed_at`).
```

```markdown
title / body 随快照回退时重嵌向量（2026-12-22 起——与 PATCH 同口径：比较回滚前后行的原值，纯状态回退不调；嵌入失败只 warn，向量留到下次回填；此前回滚不重嵌，向量停在编辑后的内容直到下次回填）；
```

```markdown
a rollback whose title / body revert re-embeds the vector (since 2026-12-22 — the PATCH rule: the row's title and body before and after are compared, a status-only rollback makes no call; an embedding failure only warns and the vector stays until the next backfill; before that a rollback did not re-embed and the vector stayed at the edited content until the next backfill)
```

```markdown
- **升级须知——2026-12-22，内容回退后向量随之重算批**：没有增删配置键、工具名、参数与事件种类，启动不会失败。回滚（含 Web UI 归档行上的「恢复」与版本链上的「回滚到此版」）在 title / body 随快照回退时多一次嵌入调用（内联等待，与 PATCH 同量级；没配 embedder 的部署空转）——回滚后的行按还原后的内容参与语义检索。不做数据迁移：升级之前回滚过的行，向量仍停在回退前内容的——需要时跑一次 `lingtai embed --force` 让全库按现行模型重算。
```

```markdown
- **Upgrade note — 2026-12-22, the rollback-reembed batch**: no config key, tool name, parameter, or event kind changed and nothing fails at startup. A rollback (the Web UI's "Restore" on an archived row and "roll back to this version" both included) whose title / body revert now makes one embedding call inline (the same order of latency as PATCH; a no-op on deployments without an embedder) — the rolled-back row takes part in semantic search as its restored content. No data migration: rows rolled back before the upgrade keep the vector of the pre-rollback content — run `lingtai embed --force` once to recompute the whole library with the current model when that matters.
```

```markdown
title / body 随快照回退时重嵌向量（与 PATCH 同口径，嵌入失败只告警）；
```

- [ ] **Step 2: 提交**（`0ee64db3`——规格 §一-7 的订正并在同一笔）

---

### Task 4: 行为门 G1、变异核验、审查链与门（读数由生成器从落盘文件装配；口径见规格 §四 / §六）

- [ ] **Step 1: 行为门 G1**——改前 / 改后两个二进制各跑三个种子（改前 = 基线 main `22d12098` 的 debug 构建，开工时取；改后 = 分支代码尖端的 debug 构建；每次运行一份新库 24 行；真嵌入模型；密钥只进运行目录里的配置文件）

```bash
cd /private/tmp/lt-n16-wt
CARGO_TARGET_DIR=/private/tmp/lt-n16-target cargo build -p lingtai-cli
cp /private/tmp/lt-n16-target/debug/lingtai /tmp/lt-n16-ctrl/bin/lingtai-after
strings /tmp/lt-n16-ctrl/bin/lingtai-after | grep -o -E '/private/tmp/lt-n1[0-9]-[a-z-]+' | sort | uniq -c   # 内嵌路径自检：只应出现本批工作树
python3 -I /tmp/lt-n16-ctrl/g1_probe.py /tmp/lt-n16-ctrl/bin/lingtai-before before --seeds 1..3
python3 -I /tmp/lt-n16-ctrl/g1_probe.py /tmp/lt-n16-ctrl/bin/lingtai-after after --seeds 1..3
python3 -I /tmp/lt-n16-ctrl/g1_judge.py
```

通过线（预登记，看改后读数之前定死）：① 回滚后 qA 向量位次 ≤ 3；② 回滚后 qB 向量位次 ≥ 10；③ 回滚后 qA 融合名次 ≤ 3。噪声尺：同一二进制同一阶段三个种子逐位相同。读数：

| 二进制 / 阶段 | qA 向量位次 | qA 融合名次 | qB 向量位次 | qB 融合名次 | qA 命中数 | qB 命中数 |
|---|---|---|---|---|---|---|
| before / after-patch（三个种子逐位相同） | 8 | 8 | 1 | 1 | 24 | 24 |
| before / after-rollback（三个种子逐位相同） | 8 | 8 | 1 | 1 | 24 | 24 |
| after / after-patch（三个种子逐位相同） | 8 | 8 | 1 | 1 | 24 | 24 |
| after / after-rollback（三个种子逐位相同） | 1 | 1 | 14 | 14 | 24 | 24 |

| 改后 种子 | ① 回滚后 qA 向量位次 ≤ 3 | ② 回滚后 qB 向量位次 ≥ 10 | ③ 回滚后 qA 融合名次 ≤ 3 | 回滚目标 / 回滚后版本链 / 状态 |
|---|---|---|---|---|
| 1 | 过（1） | 过（14） | 过（1） | v2 / [1, 2, 3] / active |
| 2 | 过（1） | 过（14） | 过（1） | v2 / [1, 2, 3] / active |
| 3 | 过（1） | 过（14） | 过（1） | v2 / [1, 2, 3] / active |

判决：**PASS**（判读脚本 `g1_judge.py`——定义逐字取自规格 §四 的预登记，判决文件 `g1-verdict.json`）。

- [ ] **Step 2: 变异核验**——变异检出 `/private/tmp/lt-n16-mut`（detached 到代码尖端）+ 变异缓存 `/private/tmp/lt-n16-target-mut`；干跑核锚点 → 基线全绿 → 起跑 → 预期脚本交叉断言（用例名 + 杀点位置 + 断言消息）

```bash
git -C /Users/hjx/workspace/lingtai worktree add --detach /private/tmp/lt-n16-mut <代码尖端>
cp -c -R /private/tmp/lt-n16-target /private/tmp/lt-n16-target-mut
python3 -I /tmp/lt-n16-ctrl/mut_run.py --dry-run
set -a; source /tmp/lt-n16-ctrl/pg.env; set +a
python3 -I /tmp/lt-n16-ctrl/mut_run.py --base
python3 -I /tmp/lt-n16-ctrl/mut_run.py --run
python3 -I /tmp/lt-n16-ctrl/mut_expect.py
```

变异清单与预期表：**尚未定稿**（收口时由生成器装配）。

- [ ] **Step 3: 审查链**——任务审查（sonnet，只读）→ 整分支终审（opus）→ 一次修复波次 → 定向复审（opus）；改了 `crates/` 就在新尖端整批重跑 Step 1 ～ Step 5

审查链：尚未走完（任务审查 → 整分支终审 → 一次修复波次 → 定向复审；收口时装配）。

- [ ] **Step 4: 门**（分支尖端；起跑前查机器负载与 PG 占用、错峰）

```bash
cd /private/tmp/lt-n16-wt
set -a; source /tmp/lt-n16-ctrl/pg.env; set +a
CARGO_TARGET_DIR=/private/tmp/lt-n16-target LINGTAI_TEST_ALL_LOG=/tmp/lt-n16-ctrl/test-all.log scripts/test-all.sh   # 尾行 `== test-all EXIT rc=N ==` 是完成标记
CARGO_TARGET_DIR=/private/tmp/lt-n16-target scripts/accept-m3.sh
```

- 全量门与 accept-m3：**尚未产出**（收口时由生成器装配）。

- [ ] **Step 5: 收口**——规格 §六 / §七、里程碑两语行、testing 两语校准句、规格索引状态、账本终态段；**停在合并确认点**（不合并、不推送）

---

## 自检（落笔时；收口时由生成器重新装配——代码块逐字取自代码尖端 `f1cc32d4`，文档块逐字取自 HEAD 的文档行，读数逐字取自落盘文件）

- **规格覆盖**：§二-1 条件重嵌 → Task 1；§二-2 失败语义 → Task 1（`rollback_reembed_failure_warns_and_keeps_the_rollback`）；§二-3 顺序 → Task 1 Step 3；§二-4 / §二-5 不动的东西 → Global Constraints；§四 领域层三条 → Task 1、REST 一条 → Task 2、行为门 → Task 4 Step 1、变异 → Task 4 Step 2；架构 / api / deployment 随动 → Task 3。
- **占位扫描**：没有留待后补的占位；尚未产出的读数（变异判决、门）在 Task 4 里显式写着「尚未产出」，收口时重新装配。
- **类型一致**：`WriteHooks::embed_memory(&self, id: &str) -> Result<()>`、`get_memory_quiet(id)`、`rollback_memory(id, version_no, actor)` 与 `crates/lingtai-memory/src/hooks.rs` / `crates/lingtai-store/src/views.rs` 一致；用例只经门面（`Lingtai::add` / `update` / `rollback` / `versions_of` / `embed_memory` / `set_status`）与 `lt.store.get_all_vectors()`。
- **反查**：`python3 -I /tmp/lt-n16-ctrl/plan_verify.py`——rust 代码块逐字存在于标签点名的提交的源文件、markdown 块逐字存在于 HEAD 的文档行，退出码 0 才落盘。

