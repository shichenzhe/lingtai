# 批 N 十六级：内容回退后向量随之重算 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `MemoryService::rollback` 成功后一律重嵌向量——回滚后的行按还原后的内容参与语义检索（此前回滚不重嵌，向量停在回退前内容）。

**Architecture:** 调用落在领域层 `MemoryService::rollback`：`rollback_memory` 成功后同步索引、旁路落审计事件，最后经 `WriteHooks::embed_memory` 一律重嵌（排在最后——它是回滚里唯一的外部 I/O；不比「内容变没变」——服务层拿不到事务内的前像，拿事务前的读当前像有并发窗口，规格 §二-1 / R-16-8）；失败只 `warn`、回滚照常成功。store 契约、`WriteHooks` 端口、REST wire、审计事件 payload 都不动。证据三层：领域层双后端矩阵（SQLite / PG 同一断言集）、REST 用例、真嵌入模型的行为门 G1；外加逐条注明杀点的变异核验。

**Tech Stack:** Rust（axum / tokio / sqlx / rusqlite / wiremock）。

**Spec:** `docs/specs/2026-12-22-rollback-reembed.md`（设计与边界以它为准；本计划是它的实施论证）

## Global Constraints

- 回滚成功后**一律重嵌**（不比回滚前后的内容）：纯状态回退（归档行恢复、pending ↔ active）也调嵌入端点恰一次、向量不变（嵌入确定时）。不做 noop 检测的理由见规格 §二-1（R-16-8：精确的检测要事务内的前像）——往回加「没变就不重嵌」的条件算回归（变异 `M2` / `M3` 守着）。
- 嵌入失败只 `tracing::warn!`、回滚照常成功；日志句 `re-embed after rollback failed; vector stays at the pre-rollback content until re-embedded (lingtai embed --force)`（修正路径写准——回填只补没有向量行的行）。
- 顺序：`rollback_memory` 成功 → `sync_index` → 旁路落 `memories.rolled_back` → 重嵌（重嵌排在最后；初版排在最前，整分支终审 I-1 之后挪后——变异 `M5` / `M14` 守着顺序、`M13` 守着索引同步）；审计事件 payload 恰四键（`memory_id` / `version_no` / `from_status` / `to_status`）不变。
- 重嵌走静默读：回滚与重嵌全程不触 `last_accessed_at`。
- 不动：store 契约（`rollback_memory` 签名与两后端实现）、`WriteHooks` 端口、REST 端点的 wire、Web UI、配置键、迁移。
- 两后端等价：判定与调用在领域层，向量写入走各后端既有的 `upsert_vector`；矩阵用例逐行断言带后端名。
- 注释：rustdoc ≤3 行（是什么 + 非显然为什么）；不写里程碑编号考古注释；中文。
- 每条重命令显式带 `CARGO_TARGET_DIR=/private/tmp/lt-n16-target`（变异检出用 `/private/tmp/lt-n16-target-mut`）；git 一律 `git -C /private/tmp/lt-n16-wt`。PG 测试 DSN 只放本机不入库的文件，不进任何提交物。
- 门只在分支尖端跑一遍；合并（`--ff-only`）之后不重跑——合并树与分支尖端同树即采纳（仓库主人 2026-12-22 的指示）。accept-m3 照跑、浏览器级不跑（本批不动 `static/` 与 UI 路由）。
- 与用户交流、提交信息、文档、代码注释均用中文；技术术语与代码标识符保持原文。

---


### Task 1: 回滚后一律重嵌（`MemoryService::rollback`）+ 领域层双后端矩阵

**Files:**
- Create: `crates/lingtai-memory/tests/rollback_reembed.rs`（双后端矩阵七条——初版三条、设计修订后五条、终审修复波次后七条）
- Modify: `crates/lingtai-memory/src/service.rs`（`MemoryService::rollback`——重嵌块 + rustdoc）
- Modify: `crates/lingtai-memory/src/facade.rs`（`Lingtai::rollback` 的 rustdoc）
- Test: `crates/lingtai-memory/tests/rollback_reembed.rs`

**Interfaces:**
- Consumes: 既有端口，签名都不变——`WriteHooks::embed_memory(&self, id: &str) -> Result<()>`（`crates/lingtai-memory/src/hooks.rs`；门面实现转 `SearchEngine::embed_memory`：静默取行 → `embed_text` → 嵌入 → `upsert_vector`，embedder 缺席空转 `Ok(())`）、`store.memories().get_memory_quiet(id)`、`store.memories().rollback_memory(id, version_no, actor)`
- Produces: 行为（签名不变）——`MemoryService::rollback` 返回 `Ok(mem)` 之前该行向量已按回滚后的内容重算（每次回滚都重嵌）；嵌入失败只 `warn`。Task 2 的 REST 用例只依赖这条行为。

- [ ] **Step 1: 写领域层失败用例**（新文件，整份、七条——最终形态〔Step 10 加的两条也在里面〕；矩阵夹具 = `lingtai_store::test_support::harness()` + `Lingtai::open_with_backend` + wiremock 的嵌入端点替身——先记入参、后按 `fail` 判失败；期望向量字面可算，不走被测代码）

**`crates/lingtai-memory/tests/rollback_reembed.rs`（提交 `e2efbd38`，逐字）**

```rust
//! 回滚后向量随之重算（规格 2026-12-22-rollback-reembed §四）：双后端等价矩阵
//! （SQLite / PG 同一断言集，断言带后端名——红了看得出是哪一臂）。回滚成功后一律
//! 重嵌、排在索引同步与审计事件之后；内容回退 / 纯状态回退 / 嵌入失败 / 补向量 / 顺序等各一条。
use lingtai_llm::EmbedCfg;
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK;
use lingtai_search::index::MemFilter;
use lingtai_search::vector::Embedder;
use lingtai_store::backend::StoreBackend;
use lingtai_store::test_support::harness;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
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

/// 「按文本算向量」的嵌入端点：按 [`text_vector`] 应答，按调用顺序记下每次嵌入的
/// 文本（失败臂也记）。开关：`fail` 回 500；`wide` 回三维向量（库是二维——维度守卫
/// 那一支）；`hold_ms` 大于零时扣住应答（顺序那一支）。`hit` 记下「端点被打到过」。
#[derive(Clone, Debug, Default)]
struct TextEmbeddings {
    texts: Arc<Mutex<Vec<String>>>,
    fail: Arc<AtomicBool>,
    wide: Arc<AtomicBool>,
    hit: Arc<AtomicBool>,
    hold_ms: Arc<AtomicU64>,
}

impl TextEmbeddings {
    fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.texts.lock().unwrap().clear();
        self.hit.store(false, Ordering::SeqCst);
    }

    fn set_fail(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }

    fn set_wide(&self, wide: bool) {
        self.wide.store(wide, Ordering::SeqCst);
    }

    fn hit(&self) -> bool {
        self.hit.load(Ordering::SeqCst)
    }

    fn hold_for(&self, d: Duration) {
        self.hold_ms.store(d.as_millis() as u64, Ordering::SeqCst);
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
        self.hit.store(true, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return ResponseTemplate::new(500);
        }
        let mut vector = text_vector(&text).to_vec();
        if self.wide.load(Ordering::SeqCst) {
            vector.push(0.5);
        }
        ResponseTemplate::new(200)
            .set_body_json(json!({
                "data": [{"index": 0, "embedding": vector}]
            }))
            .set_delay(Duration::from_millis(self.hold_ms.load(Ordering::SeqCst)))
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

/// `memories.rolled_back` 事件的条数（最近 10 条里数）。
async fn rolled_back_count(lt: &Lingtai) -> usize {
    lt.store
        .list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10)
        .await
        .unwrap()
        .len()
}

/// 纯 BM25 检索（不走嵌入端点）是否命中这一行——读的是索引里的内容。
async fn bm25_hits(lt: &Lingtai, q: &str, id: &str) -> bool {
    lt.bm25_search(q, &MemFilter::default(), 10)
        .await
        .unwrap()
        .into_iter()
        .any(|h| h.id == id)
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

/// 内容回退后向量跟着换：正文回退、标题回退各恰调一次、入参是回退后的嵌入
/// 文本、库内向量换成它的（矩阵：两后端同一断言集）。
#[tokio::test]
async fn rollback_reembeds_content_reverts() {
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
    }
}

/// 纯状态回退（归档 → 回滚到归档前的快照）也重嵌恰一次——一律重嵌是规格
/// §二-1 的裁定（事务前的读当不了「内容变没变」的前像）；内容没变，向量逐位
/// 不变；回滚与重嵌都不触访问时刻（矩阵）。
#[tokio::test]
async fn rollback_reembeds_status_only_reverts_without_changing_the_vector() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        lt.set_status(&id, MemoryStatus::Archived, "human:hjx", "人工归档")
            .await
            .unwrap();
        let target = last_snapshot(&lt, &id).await;
        emb.clear();
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.status, MemoryStatus::Active, "[{name}] 归档行已恢复");
        assert_eq!(
            emb.texts(),
            [embed_text(T1)],
            "[{name}] 纯状态回退也重嵌恰一次"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(T1)),
            "[{name}] 纯状态回退：向量不变"
        );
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
/// 一条；向量仍是回退前的（行原本有向量，回填只补缺行、不碰它——再对这一行写
/// 一次内容、或 `lingtai embed --force` 全库重算，才会换）（矩阵）。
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
        let rolled_back = rolled_back_count(&lt).await;
        assert_eq!(
            rolled_back, 1,
            "[{name}] 审计事件照落一条（实得 {rolled_back}）"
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

/// 写入时没配 embedder、之后配上了：回滚顺带把向量补上（一律重嵌的副产品；
/// 规格 §三）（矩阵）。
#[tokio::test]
async fn rollback_backfills_the_vector_when_the_embedder_arrives_later() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, None).await;
        let id = lt.add(mem(T1)).await.unwrap().id;
        lt.update(&id, &mem(T2), "human:hjx", "edit").await.unwrap();
        assert!(
            lt.store.get_all_vectors().await.unwrap().is_empty(),
            "[{name}] 夹具前提：没配 embedder 时写入不留向量"
        );
        lt.set_embedder(Some(embedder_for(&server.uri())));
        let target = last_snapshot(&lt, &id).await;
        emb.clear();
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.body, T1.1, "[{name}] 正文已回退");
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(T1)),
            "[{name}] 回滚顺带补上向量"
        );
        assert_eq!(emb.texts(), [embed_text(T1)], "[{name}] 补向量恰调一次");
    }
}

/// 重嵌排在索引同步与审计事件之后：重嵌是回滚里唯一的外部 I/O（嵌入客户端缺省
/// 总超时 60 秒）——端点扣着不回话时索引已是回滚后的内容、审计事件已落库、向量
/// 仍是回退前的，回话后向量才换。两个英文词各只出现在一版正文里（BM25 按词 OR）。
#[tokio::test]
async fn rollback_syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder() {
    let h = harness().await;
    let (server, emb) = mount().await;
    let restored = ("标题甲", "正文甲 zebra：回滚后的内容");
    let withdrawn = ("标题甲", "正文乙 walrus：回滚前被撤回的内容");
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, restored).await;
        write_embedded(&lt, Some(&id), withdrawn).await;
        let target = last_snapshot(&lt, &id).await;
        assert!(
            bm25_hits(&lt, "walrus", &id).await,
            "[{name}] 夹具前提：索引里是被撤回的内容"
        );

        emb.clear();
        emb.hold_for(Duration::from_secs(5));
        let rollback = lt.rollback(&id, target, "human:bob");
        tokio::pin!(rollback);
        // 跑到嵌入端点被打到为止（端点此刻扣着不回话）。`biased` + sleep 分支在前：
        // 测试任务被饿死到扣住期之后才恢复时，这一轮先落到 sleep、回到循环条件退出，
        // 报的是下面窗口守卫的「仪器红」，不是「回话之前就返回了」的误导性红
        while !emb.hit() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut rollback => panic!("[{name}] 回滚在嵌入端点回话之前就返回了：{out:?}"),
            }
        }
        let held_for = Instant::now();
        assert!(
            !bm25_hits(&lt, "walrus", &id).await,
            "[{name}] 嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步）"
        );
        assert!(
            bm25_hits(&lt, "zebra", &id).await,
            "[{name}] 嵌入端点还扣着：索引里已是回滚后的内容"
        );
        let rolled_back = rolled_back_count(&lt).await;
        assert_eq!(
            rolled_back, 1,
            "[{name}] 嵌入端点还扣着：审计事件已经落库（实得 {rolled_back}）"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(withdrawn)),
            "[{name}] 嵌入端点还扣着：向量仍是回退前内容的"
        );
        // 窗口守卫：上面四次读必须在扣住期内读完——读不完说明机器太慢、读数不可信
        // （响亮红，不静默放行）
        assert!(
            held_for.elapsed() < Duration::from_secs(4),
            "[{name}] 仪器：扣住期内没读完（{:?}）——放宽 hold 再跑",
            held_for.elapsed()
        );

        let out = rollback.await.unwrap();
        assert_eq!(out.body, restored.1, "[{name}] 回滚已持久：正文已回退");
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(restored)),
            "[{name}] 端点回话后：向量换成回退后文本的"
        );
        emb.hold_for(Duration::ZERO);
    }
}

/// 端点回的向量维度与库不符（换过嵌入模型）：向量写入被 store 的维度守卫拒绝——
/// 在回滚这里与端点 500 是同一支：只告警、回滚照常成功、向量不动（矩阵）。
#[tokio::test]
async fn rollback_warns_when_the_vector_is_rejected_by_the_dims_guard() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        write_embedded(&lt, Some(&id), T2).await;
        let before = vector_of(&lt, &id).await;
        assert_eq!(before, text_vector(&embed_text(T2)), "[{name}] 夹具前提");

        emb.set_wide(true);
        emb.clear();
        let target = last_snapshot(&lt, &id).await;
        let out = lt
            .rollback(&id, target, "human:bob")
            .await
            .unwrap_or_else(|e| panic!("[{name}] 维度守卫拒绝不得让回滚失败：{e:#}"));
        assert_eq!(out.body, T1.1, "[{name}] 回滚已持久：正文已回退");
        assert_eq!(
            emb.texts(),
            [embed_text(T1)],
            "[{name}] 失败臂确实打了嵌入端点（入参是回退后的文本）"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            before,
            "[{name}] 维度不符：向量仍是回退前的"
        );
        emb.set_wide(false);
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

Expected: 四条 FAILED、一条 ok（`rollback_without_embedder_is_a_no_op` 在基线上就过——它守的是「没配 embedder 不炸」）。读数 `t5-red-baseline.raw`（五条用例的那一版；Step 10 加的两条的红见 Step 10；实现临时换回基线 `5c773b96` 的 `service.rs`、跑完 `git checkout --` 还原后取的）：

- `test result: FAILED. 1 passed; 4 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.82s`

| 位置 | 断言消息 | 左值 | 右值 |
|---|---|---|---|
| `lingtai-memory/tests/rollback_reembed.rs:293:9` | assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本） | `[]` | `["标题甲\n\n正文甲：第一版的正文内容"]` |
| `lingtai-memory/tests/rollback_reembed.rs:201:9` | assertion `left == right` failed: [sqlite] 正文回退：库内向量换成回退后文本的向量 | `[0.6186274, 0.32843137]` | `[0.66176474, 0.31666666]` |
| `lingtai-memory/tests/rollback_reembed.rs:366:9` | assertion `left == right` failed: [sqlite] 回滚顺带补上向量 | `[]` | `[0.66176474, 0.31666666]` |
| `lingtai-memory/tests/rollback_reembed.rs:249:9` | assertion `left == right` failed: [sqlite] 纯状态回退也重嵌恰一次 | `[]` | `["标题甲\n\n正文甲：第一版的正文内容"]` |

- [ ] **Step 3: 实现**（`rollback_memory` 成功之后插入重嵌调用——初版排在 `sync_index` 之前，Step 10 挪到审计事件之后；下面的代码块是最终形态；rustdoc 同步）

**`crates/lingtai-memory/src/service.rs`（提交 `e2efbd38`，逐字）**

```rust
    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1），
    /// 成功后同步索引、旁路落 `memories.rolled_back`，最后重嵌向量（一律重嵌，
    /// 失败仅 warn；失败语义与并发窗口见 docs/architecture.md）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        let before = self.store.memories().get_memory_quiet(id).await?;
        let mem = self
            .store
            .memories()
            .rollback_memory(id, version_no, actor)
            .await?;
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
        // 回滚是一次内容写，写后重嵌向量（对称落点：PATCH / edit 提案应用）。
        // 一律重嵌、不拿事务前的读当「内容变没变」的前像——窗口里插进来的写
        // 会让它误判。排在索引同步与审计事件之后：重嵌是这里唯一的外部 I/O
        // （嵌入客户端缺省总超时 60 秒），端点挂着时索引一致与审计留痕不受它
        // 拖累（见 docs/architecture.md）
        if let Err(e) = self.hooks.embed_memory(&mem.id).await {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "re-embed after rollback failed; vector stays at the pre-rollback content \
                 until re-embedded (lingtai embed --force)");
        }
        Ok(mem)
    }
```

- [ ] **Step 4: 跑用例，确认绿**（命令同 Step 2）

Expected: 读数 `t5-green.raw`（五条用例的那一版；七条的最终绿见 Step 10；PG 臂在跑——`harness()` 的 PG 臂只在 `LINGTAI_TEST_PG_DSN` 已设时出现；裸跑没设环境变量时会静默跳过那一步，经 `scripts/test-all.sh` 跑时恒注入）：

- `test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.72s`

- [ ] **Step 5: 门面 rustdoc 随动**

**`crates/lingtai-memory/src/facade.rs`（提交 `e2efbd38`，逐字）**

```rust
    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1），
    /// 成功后同步索引、旁路落 `memories.rolled_back` 审计事件，最后重嵌向量
    /// （一律，失败仅 warn；深语义见 docs/architecture.md 的归档行一条）。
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

Expected: 两条都 rc=0（读数 `t5-clippy.raw`：`fmt rc=0 rc=0`；clippy 与 fmt 的 warning / error 行数 0）；最终形态的读数 `t6-clippy.raw`（fmt rc=0、clippy rc=0）。首轮 clippy 在新测试文件里挑出过一处写法（`rollback_reembed.rs` 的 `map(|b| u32::from(b))` → `map(u32::from)`，读数 `t3-clippy-red.raw`）。

- [ ] **Step 7: 提交**

```bash
git -C /private/tmp/lt-n16-wt add crates/lingtai-memory/src/service.rs crates/lingtai-memory/src/facade.rs crates/lingtai-memory/tests/rollback_reembed.rs
git -C /private/tmp/lt-n16-wt commit -m "feat(memory): 内容回退后向量随之重算……"
```

- [ ] **Step 8: 控制者自查（一）——断言顺序与缺行语义**（提交 `f1cc32d4`；当时还是条件判定的那一版）

盘断言的可达性：Step 1 初版里「嵌入端点恰被调一次」排在「库内向量换成回退后文本的」之前，单点变异都先死在前者——本批最核心的那条断言在哪个后端上都独自到不了。改两处：① 正文回退与标题回退两步里，向量断言挪到调用记录之前；② `vector_of` 缺向量行时返回空向量、不再在辅助函数里 panic——缺行与错值落在同一条断言上，杀点就是那条断言所在的行（REST 用例的同名辅助函数同改）。

- [ ] **Step 9: 控制者自查（二）——设计修订 R-16-8：一律重嵌，撤回条件判定**（代码提交 `68dc684b`，文档提交 `3f65b76e`）

规格初稿（`5c773b96`）是条件重嵌（R-16-1：比回滚前后行的 title / body）。重盘 §二-1 的并发窗口时发现推演不成立：`before` 取在事务之前——① 静读取读到 C0 → ② 并发写把行改成 C1、向量换成 V1 → ③ 回滚事务把行还原成快照内容 C0 → ④ 比 C0 与 C0「内容没变」、不重嵌——向量停在 V1（已撤回内容的向量）上（任务审查 Minor F-1 独立复核出同一条交错）。精确的 noop 检测要事务内的前像：改 store 契约（两后端 + views + 三处测试桥）或回滚后读版本链（读在事务之外，仍不精确）都得不偿失；回滚是 admin 级低频操作，一律重嵌。代价：纯状态回退多一次嵌入调用（向量不变）。

改动：实现去掉条件（Step 3 的代码块是改后形态）；领域层用例从三条改成五条——`rollback_reembeds_content_reverts`、`rollback_reembeds_status_only_reverts_without_changing_the_vector`（也调恰一次、向量不变、不触 `last_accessed_at`）、`rollback_reembed_failure_warns_and_keeps_the_rollback`、`rollback_without_embedder_is_a_no_op`、`rollback_backfills_the_vector_when_the_embedder_arrives_later`（规格 §三 第一条的显式用例）；REST 用例的纯状态回退一步改成「也调恰一次、向量不变」并改名 `rollback_reembeds_over_rest`；规格与两语文档随动。

修订的红（新用例对条件判定的实现；读数 `t5-red-conditional.raw`）：

| 位置 | 断言消息 | 左值 | 右值 |
|---|---|---|---|
| `lingtai-memory/tests/rollback_reembed.rs:249:9` | assertion `left == right` failed: [sqlite] 纯状态回退也重嵌恰一次 | `[]` | `["标题甲\n\n正文甲：第一版的正文内容"]` |
| `lingtai-server/tests/serve.rs:3240:5` | assertion `left == right` failed: 纯状态回退也重嵌恰一次 | `[]` | `["第一版正文内容"]` |

上面 Step 2 与 Step 4 引的红 / 绿读数是设计修订之后的形态（五条用例）。行为门 G1 与变异核验在新尖端重跑（Task 4）。

- [ ] **Step 10: 整分支终审修复波次**（代码提交 `f6d3ffd2`，文档提交 `38651163`）

整分支终审（opus，只读）：0 Critical / 2 Important / 14 Minor。两条 Important 都采纳。**I-1 顺序**——初版把重嵌排在 `sync_index` 与审计事件之前，而它是回滚里唯一的外部 I/O（嵌入客户端缺省总超时 60 秒，serve 的装配处没有收紧、也没有配置键），端点挂起时这 60 秒里 tantivy 形态的 BM25 仍指向回滚前内容、`memories.rolled_back` 的落库被推后；改成 `rollback_memory` → `sync_index` → 审计事件 → 重嵌（改前的两步位置不动，回滚应答仍等嵌入完成）。**I-2 修正路径**——「向量留到下次回填」对主场景不成立：回填只补没有向量行的行（`engine_backfill.rs:47–66`、`backfill_sched.rs:6–7`），回填修不了行原本有向量的——再对这一行写一次内容，或 `lingtai embed --force` 全库重算；本批的文档句与日志句写准，PATCH / 提案应用 / upsert-by-source 三处存量句的同款措辞不在本批改（规格 §七）。

TDD（先写用例、在修前实现上取红）：新加矩阵用例 `rollback_syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`（端点替身扣住应答 5 秒；端点被打到之后、还扣着的时候，用纯 BM25 查询读索引〔两个英文词各自只出现在一版正文里——BM25 查询按词 OR〕、读 `memories.rolled_back` 的条数；端点回话后向量才换；另有一条「扣住期内没读完就响亮红」的窗口守卫）与 `rollback_warns_when_the_vector_is_rejected_by_the_dims_guard`（端点回三维、库是二维 → 回滚 Ok、向量不动——规格 §二-2 明文声称的边界此前没有端到端证据，终审 C-3）。红（最终形态的用例对修前的 `service.rs`——实现临时换回 `6a9c48a5` 的那一份、跑完从修复后副本还原后取的）：

- `test result: FAILED. 6 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.97s`

| 位置 | 断言消息 | 左值 | 右值 |
|---|---|---|---|
| `lingtai-memory/tests/rollback_reembed.rs:447:9` | [sqlite] 嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步） | `` | `` |

改后（把重嵌块连同注释挪到 `audit_event(...).await;` 之后；日志句换成写准修正路径的那一句；门面 rustdoc 的列举顺序同步——Step 3 / Step 5 的代码块就是改后形态）：

**`crates/lingtai-memory/src/service.rs`（提交 `e2efbd38`，逐字）**

```rust
    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1），
    /// 成功后同步索引、旁路落 `memories.rolled_back`，最后重嵌向量（一律重嵌，
    /// 失败仅 warn；失败语义与并发窗口见 docs/architecture.md）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        let before = self.store.memories().get_memory_quiet(id).await?;
        let mem = self
            .store
            .memories()
            .rollback_memory(id, version_no, actor)
            .await?;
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
        // 回滚是一次内容写，写后重嵌向量（对称落点：PATCH / edit 提案应用）。
        // 一律重嵌、不拿事务前的读当「内容变没变」的前像——窗口里插进来的写
        // 会让它误判。排在索引同步与审计事件之后：重嵌是这里唯一的外部 I/O
        // （嵌入客户端缺省总超时 60 秒），端点挂着时索引一致与审计留痕不受它
        // 拖累（见 docs/architecture.md）
        if let Err(e) = self.hooks.embed_memory(&mem.id).await {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "re-embed after rollback failed; vector stays at the pre-rollback content \
                 until re-embedded (lingtai embed --force)");
        }
        Ok(mem)
    }
```
绿（领域层、REST、记忆 crate 全部测试目标、fmt / clippy）：

- `test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 20.47s`

- `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 106 filtered out; finished in 1.18s`

- `cargo test -p lingtai-memory`：11 个测试目标、185 passed / 0 failed（读数 `t6-memory.raw`；无 skip-warn——PG 臂在跑）
- fmt / clippy：`fmt rc=0、clippy rc=0`（warning / error 行数 0）。

改了 `crates/`——行为门 G1（Task 4 Step 1）、变异批（Task 4 Step 2）与两道门（Task 4 Step 4）在新尖端整批重跑。

- [ ] **Step 11: 定向复审尾项**（测试文件提交 `e2efbd38`，文档提交 `f8635079`）

定向复审（opus，只读；范围 `6a9c48a5..38651163`）判决修复波次 16 条全部处置、没有新的 Critical / Important，新提 8 条 Minor。本步只动测试文件（生产代码逐字不变）。**N-7（可靠性）**：顺序用例里「跑到端点被打到为止」的 `tokio::select!` 加 `biased;` 并把 sleep 分支放在前面——测试任务被饿死到扣住期之后才恢复时，无 `biased` 的 `select!` 可能先轮询 `rollback` 分支并在一次轮询内跑完、报「回滚在嵌入端点回话之前就返回了」的误导性红；改后这一轮先落到 sleep、回到循环条件退出，报的是窗口守卫的「仪器红：扣住期内没读完」。没有假绿路径（复审对过：`hit` 在替身收到请求时置真，读到后 future 不再被轮询）。**N-6（用例精度）**：扣住期内补一条「向量仍是回退前内容的」断言（读库内向量 == 被撤回文本的向量）——此前 rustdoc 里「回话后向量**才**换」的「才」没有被断言钉住；现在四次读都在扣住期内，窗口守卫盖住全部四次。**N-5（措辞）**：`rollback_reembed_failure_warns_and_keeps_the_rollback` 的 rustdoc「只有强制重嵌会修」过排他（同一用例后半「端点恢复后再回退一次、向量跟上」就说明任何后续内容写也会重算这一行），改成「再对这一行写一次内容、或 `lingtai embed --force` 全库重算，才会换」。**N-8 / F-2**：文件头、替身 `TextEmbeddings`、顺序用例三处 rustdoc 从四行压到三行。Step 1 的代码块就是改后形态。

红（最终形态的七条用例对修前实现〔`6a9c48a5` 的 `service.rs`——换回后相对 `6a9c48a5` 差异 0 行，跑完从副本还原后相对 HEAD 差异 0 行〕）：

- `test result: FAILED. 6 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.72s`

| 位置 | 断言消息 | 左值 | 右值 |
|---|---|---|---|
| `lingtai-memory/tests/rollback_reembed.rs:447:9` | [sqlite] 嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步） | `` | `` |

新加的那条向量断言没有「修前红」——它钉的是最终实现已有的行为；判别力由变异证：「回滚顺手清掉该行的向量」（`M10` / `M12`）此前在顺序用例上存活，补断言之后杀在它上面（Task 4 Step 2 的逐条判决）。

绿：

- `test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 20.55s`

- `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 106 filtered out; finished in 1.29s`

- `cargo test -p lingtai-memory`：11 个测试目标、185 passed / 0 failed（读数 `t7-memory-r4.raw`；无 skip-warn——PG 臂在跑）
- fmt / clippy：`fmt rc=0、clippy rc=0`（warning / error 行数 0）。

改了 `crates/`——变异批（Task 4 Step 2）与两道门（Task 4 Step 4）在新尖端整批重跑；行为门 G1 不重跑（只动测试文件，裁定 R-16-17）。


---

### Task 2: REST 用例——`rollback_reembeds_over_rest`

**Files:**
- Modify: `crates/lingtai-server/tests/serve.rs`（在 `没配 embedder：更新臂不重嵌…` 那条用例之后插入）
- Test: `crates/lingtai-server/tests/serve.rs`

**Interfaces:**
- Consumes: Task 1 的行为（`POST /api/memories/{id}/rollback/{version_no}` 的 wire 不变）；夹具 `state_with_embedder`（dims=2，**不自动审**——save 落 pending，用例里显式 `POST /status active`）、`add_memory_id` / `req_json` / `versions_of` / `json_body`
- Produces: 无（只加用例）

- [ ] **Step 1: 写失败用例**（端点替身按正文字节和 / 字符数算二维向量——三版正文两两不同；流程：save → 批准 → PATCH 第二版 → 回滚到最新快照 → 归档再回滚〔也调恰一次〕→ 端点 500 下 PATCH 第三版再回滚）

**`crates/lingtai-server/tests/serve.rs`（提交 `e2efbd38`，逐字）**

```rust
/// 回滚后一律重嵌（规格 2026-12-22-rollback-reembed §四）：save → PATCH 之后回滚到
/// 改动前的快照——嵌入端点的末次入参是回退后的正文、库内向量换成它的；纯状态回退
/// 也调恰一次、向量不变；端点 500 时回滚仍 200（失败只告警），向量留在回退前的。
#[tokio::test]
async fn rollback_reembeds_over_rest() {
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

    // 纯状态回退（归档 → 回滚到归档前的快照）：一律重嵌——也调恰一次，向量不变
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
    assert_eq!(emb.inputs(), ["第一版正文内容"], "纯状态回退也重嵌恰一次");
    assert_eq!(vector_of(&lt, &id).await, first, "纯状态回退：向量不变");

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

Expected: FAILED（读数 `t5-red-baseline.raw` 的 REST 段——实现临时换回基线时取的）：

- `test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 106 filtered out; finished in 1.04s`

| 位置 | 断言消息 | 左值 | 右值 |
|---|---|---|---|
| `lingtai-server/tests/serve.rs:3220:5` | assertion `left == right` failed: 回滚后重嵌的入参是回退后的正文 | `Some("第二版正文内容")` | `Some("第一版正文内容")` |

- [ ] **Step 3: 跑用例，确认绿**（命令同 Step 2；实现已在 Task 1）

Expected: 读数 `t5-green.raw`：

- `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 106 filtered out; finished in 1.21s`

- [ ] **Step 4: 提交**

```bash
git -C /private/tmp/lt-n16-wt add crates/lingtai-server/tests/serve.rs
git -C /private/tmp/lt-n16-wt commit -m "test(server): REST 面加一条 rollback_reembeds_over_rest……"
```

---

### Task 3: 文档随动（两语）

**Files:**
- Modify: `docs/api.zh-CN.md` / `docs/api.md`（回滚的路由行 + 「版本与回滚」段各一句；修订后的措辞——一律重嵌；终审修复波次再写准修正路径、顺序与 60 秒应答窗口——Step 2 的后一笔）
- Modify: `docs/architecture.zh-CN.md` / `docs/architecture.md`（已知边界句：回滚不再属于「不重嵌向量」）
- Modify: `docs/deployment.zh-CN.md` / `docs/deployment.md`（升级须知一条）
- Modify: `CLAUDE.md`（关键结构决策的回滚条补一句）
- Modify: `docs/specs/2026-12-22-rollback-reembed.md`（§一-7 订正；里程碑两语行与 testing 两语校准句在收口笔补）

- [ ] **Step 1: 逐处落笔**（下列 markdown 块逐字是 HEAD 文档行里的片段——落笔后看词级差异，别只核锚点）

```markdown
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ | 回滚到第 N 号快照（落 `memories.rolled_back` 审计事件；成功后重嵌向量） |
```

```markdown
回滚成功后内联重嵌向量（2026-12-22 起——一律重嵌、不比前后内容：归档行恢复这类纯状态回退也调一次，向量不变〔嵌入端点逐次给出同一向量时〕；重嵌排在索引同步与审计事件之后，端点挂着时这两步不受它拖累、回滚应答最长等约 60 秒〔嵌入客户端缺省总超时〕；多出的一次嵌入调用与 PATCH 同量级；嵌入失败——含向量写入被维度守卫拒绝——只 warn、回滚照常成功：行原本有向量的，向量停在回退前内容〔回填只补没有向量的行、修不了它——再对这一行写一次内容，或 `lingtai embed --force` 全库重算〕；重嵌走静默读，不触 `last_accessed_at`）。
```

```markdown
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ | roll the row back to snapshot N (emits `memories.rolled_back`; re-embeds on success) |
```

```markdown
The rollback re-embeds the vector inline after it succeeds (since 2026-12-22 — unconditionally, without comparing the row before and after: a status-only rollback such as restoring an archived row makes the call too and its vector stays the same as long as the embedding endpoint answers the same each time; the re-embed comes after the index sync and the audit event, so a hanging endpoint holds up neither of those — only the response, for up to about 60 seconds, the embedding client's default total timeout; the extra embedding call costs about what PATCH's does; an embedding failure — a vector write rejected by the dims guard included — only warns and the rollback still succeeds: a row that already had a vector keeps the pre-rollback one (the backfill only fills rows without a vector and does not fix it — another write to the row, or `lingtai embed --force` over the whole store, recomputes it); the re-embed is a quiet read and does not feed `last_accessed_at`).
```

```markdown
回滚成功后重嵌向量（2026-12-22 起——一律重嵌、不比前后内容：事务之前的静读取当不了「内容变没变」的前像，窗口里插进来的写会让它误判；纯状态回退也调、向量不变〔嵌入确定时〕；重嵌排在索引同步与审计事件之后——它是回滚里唯一的外部 I/O〔嵌入客户端缺省总超时 60 秒〕，端点挂着时索引一致与审计留痕不受它拖累；嵌入失败——含向量写入被维度守卫拒绝——只 warn：行原本有向量的停在回退前内容〔回填只补没有向量的行、修不了它——再对这一行写一次内容或 `lingtai embed --force` 才重算〕，原本没有向量的等下次回填；内容写后的向量只是尽力收敛到当前内容——两次内容写在同一次嵌入的时长内交错时，后写者的重嵌可能先落〔PATCH / 提案应用 / upsert-by-source 共有的存量竞争〕；此前回滚不重嵌，向量停在编辑后的内容）；
```

```markdown
a rollback re-embeds the vector after it succeeds (since 2026-12-22 — unconditionally, without comparing the row before and after: the quiet read taken before the transaction is no pre-image, a write slipping into that window would fool the comparison; a status-only rollback makes the call too and its vector stays the same when the embedding is deterministic; the re-embed comes after the index sync and the audit event — it is the only external I/O in a rollback (the embedding client's default total timeout is 60 seconds), so a hanging endpoint holds up neither index consistency nor the audit trail; an embedding failure — a vector write rejected by the dims guard included — only warns: a row that already had a vector keeps the pre-rollback one (the backfill only fills rows without a vector and does not fix it — another write to the row, or `lingtai embed --force`, recomputes it), a row without one gets it on the next backfill; after a content write the vector only converges on the current content best-effort — when two content writes interleave within one embedding's duration the later writer's re-embed may land first (a race PATCH, proposal apply and upsert-by-source share); before that a rollback did not re-embed and the vector stayed at the edited content)
```

```markdown
- **升级须知——2026-12-22，内容回退后向量随之重算批**：没有增删配置键、工具名、参数与事件种类，启动不会失败。每次回滚（含 Web UI 归档行上的「恢复」与版本链上的「回滚到此版」）多一次嵌入调用（一律重嵌——归档行恢复这类纯状态回退也调；内联等待，与 PATCH 同量级——嵌入端点挂起时回滚应答最长等约 60 秒，索引同步与审计事件排在重嵌之前、不受它拖累；没配 embedder 的部署空转）——回滚后的行按还原后的内容参与语义检索。不做数据迁移：升级之前回滚过的行，向量仍停在回退前内容的；升级后回滚重嵌失败（日志 `re-embed after rollback failed`）留下的也是陈旧向量——回填只补没有向量的行——需要时跑一次 `lingtai embed --force` 让全库按现行模型重算。
```

```markdown
- **Upgrade note — 2026-12-22, the rollback-reembed batch**: no config key, tool name, parameter, or event kind changed and nothing fails at startup. Every rollback (the Web UI's "Restore" on an archived row and "roll back to this version" both included) now makes one embedding call inline (unconditionally — a status-only rollback such as restoring an archived row makes it too; the same order of latency as PATCH — when the embedding endpoint hangs the rollback response waits up to about 60 seconds, while the index sync and the audit event, which come before the re-embed, are unaffected; a no-op on deployments without an embedder) — the rolled-back row takes part in semantic search as its restored content. No data migration: rows rolled back before the upgrade keep the vector of the pre-rollback content, and so does a row whose rollback re-embed failed after the upgrade (log line `re-embed after rollback failed`) — the backfill only fills rows without a vector — run `lingtai embed --force` once to recompute the whole library with the current model when that matters.
```

```markdown
成功后一律重嵌向量（不拿事务前的读当前像——有并发窗口；嵌入失败只告警）；
```

- [ ] **Step 2: 提交**（`0ee64db3`——规格 §一-7 的订正并在同一笔）

---

### Task 4: 行为门 G1、变异核验、审查链与门（读数由生成器从落盘文件装配；口径见规格 §四 / §六）

- [ ] **Step 1: 行为门 G1**——改前 / 改后两个二进制各跑三个种子（改前 = 基线 main `22d12098` 的 debug 构建，开工时取；改后 = 分支代码尖端的 debug 构建；每次运行一份新库 24 行；真嵌入模型；密钥只进运行目录里的配置文件。终审修复波次改了生产代码，在新尖端重建二进制重跑——共三轮：`88e75f97` / `68dc684b` / `f6d3ffd2`，下面的命令块是第三轮的执行体全文，读数取自最新一轮。定向复审尾项〔`e2efbd38`〕只动测试文件、生产代码逐字不变——不重跑，裁定 R-16-17）

```bash
#!/bin/bash
# 批 N 十六级 行为门 G1 第三轮（整分支终审修复波次之后：代码尖端 f6d3ffd2——改了生产代码，按规矩重建二进制重跑）：
# 重建改后二进制 → strings 自检 → 三个种子的探针（真嵌入模型）→ 判读。探针跑时不与 cargo 并行（本脚本独占机器的 cargo）。
# 用法：g1_round3.sh <轮次标签>；读数落 /tmp/lt-n16-ctrl/{build-after,g1-after}-<标签>.{raw,txt}
TAG="${1:?轮次标签}"
C=/tmp/lt-n16-ctrl; W=/private/tmp/lt-n16-wt; T=/private/tmp/lt-n16-target
cd "$W" || exit 1
export CARGO_TARGET_DIR="$T"
TIP=$(rtk proxy git -C "$W" rev-parse --short=8 HEAD); CODE=$(rtk proxy git -C "$W" log --format=%h -1 -- crates)
{ echo "分支尖端 $TIP  代码尖端 $CODE  CARGO_TARGET_DIR=$CARGO_TARGET_DIR  起跑 $(date +%H:%M:%S)"; } > "$C/build-after-$TAG.raw"
cargo build -p lingtai-cli --bin lingtai >> "$C/build-after-$TAG.raw" 2>&1; rc=$?
echo "build rc=$rc" >> "$C/build-after-$TAG.raw"
[ "$rc" = 0 ] || { echo "构建失败（rc=$rc）"; exit 1; }
cp "$T/debug/lingtai" "$C/bin/lingtai-after-$TAG"
{
  echo "二进制 ${C}/bin/lingtai-after-${TAG}（代码尖端 ${CODE}）"
  echo "strings 自检——内嵌的本批工作树路径出现次数：$(strings "$C/bin/lingtai-after-$TAG" | grep -c '/private/tmp/lt-n16-wt')"
  echo "strings 自检——内嵌的别的 lt-* 工作树路径出现次数（应 0）：$(strings "$C/bin/lingtai-after-$TAG" | grep -E '/private/tmp/lt-[a-z0-9]+-wt' | grep -v -c '/private/tmp/lt-n16-wt')"
  echo "strings 自检——回滚重嵌失败的日志句（修复后的措辞）出现次数（应 ≥ 1）：$(strings "$C/bin/lingtai-after-$TAG" | grep -c 're-embed after rollback failed; vector stays at the pre-rollback content')"
  echo "strings 自检——旧措辞出现次数（应 0）：$(strings "$C/bin/lingtai-after-$TAG" | grep -c 're-embed after rollback failed; vector stale until next backfill')"
  echo "嵌入端口：$(nc -z 127.0.0.1 8002 2>&1 && echo open)"
  echo "负载：$(uptime | sed -E 's/.*load averages*: //')  在跑的 cargo 进程数：$(ps -axo command | grep -c -E '^(cargo|rustc)')"
} > "$C/g1-after-$TAG.txt"
python3 -I "$C/g1_probe.py" "$C/bin/lingtai-after-$TAG" after --seeds 1..3 >> "$C/g1-after-$TAG.txt" 2>&1; prc=$?
echo "probe rc=$prc" >> "$C/g1-after-$TAG.txt"
python3 -I "$C/g1_judge.py" >> "$C/g1-after-$TAG.txt" 2>&1; jrc=$?
echo "judge rc=$jrc" >> "$C/g1-after-$TAG.txt"
echo "残留的 serve 进程数（应 0）：$(ps -axo command | grep -c -E '[l]ingtai-after-'"$TAG"'.*serve')" >> "$C/g1-after-$TAG.txt"
echo "g1 $TAG done $(date +%H:%M:%S)" > "$C/g1-$TAG.done"
```

通过线（预登记，看改后读数之前定死）：① 回滚后 qA 向量位次 ≤ 3；② 回滚后 qB 向量位次 ≥ 10；③ 回滚后 qA 融合名次 ≤ 3。噪声尺：同一二进制同一阶段三个种子逐位相同。读数：

| 二进制 / 阶段 | qA 向量位次 | qA 融合名次 | qB 向量位次 | qB 融合名次 | qA 命中数 | qB 命中数 |
|---|---|---|---|---|---|---|
| 改前二进制 · PATCH 之后（三个种子逐位相同） | 8 | 8 | 1 | 1 | 24 | 24 |
| 改前二进制 · 回滚之后（三个种子逐位相同） | 8 | 8 | 1 | 1 | 24 | 24 |
| 改后二进制 · PATCH 之后（三个种子逐位相同） | 8 | 8 | 1 | 1 | 24 | 24 |
| 改后二进制 · 回滚之后（三个种子逐位相同） | 1 | 1 | 14 | 14 | 24 | 24 |

| 改后 种子 | ① 回滚后 qA 向量位次 ≤ 3 | ② 回滚后 qB 向量位次 ≥ 10 | ③ 回滚后 qA 融合名次 ≤ 3 | 回滚目标 / 回滚后版本链 / 状态 |
|---|---|---|---|---|
| 1 | 过（1） | 过（14） | 过（1） | v2 / [1, 2, 3] / active |
| 2 | 过（1） | 过（14） | 过（1） | v2 / [1, 2, 3] / active |
| 3 | 过（1） | 过（14） | 过（1） | v2 / [1, 2, 3] / active |

判决：**PASS**（判读脚本 `g1_judge.py`——定义逐字取自规格 §四 的预登记，判决文件 `g1-verdict.json`）。

- [ ] **Step 2: 变异核验**——变异检出 `/private/tmp/lt-n16-mut`（detached 到代码尖端）+ 变异缓存 `/private/tmp/lt-n16-target-mut`；干跑核锚点 → 基线全绿 → 起跑 → 预期脚本交叉断言（用例名 + 杀点位置 + 断言消息；预期表在起跑之前落盘）。清单共四轮：条件判定那一版 18 条（`f1cc32d4`）、一律重嵌但重嵌前置 12 条（`68dc684b`）、终审修复波次之后 15 条（`f6d3ffd2`）、定向复审尾项之后 15 条（`e2efbd38`——清单不变，预期表改三处并在起跑前落盘）——前三轮留档不计。第四轮的交叉断言一次过（没有仪器红）。第三轮的交叉断言在 `M13` 的 `domain` 判据上停过一次（仪器红，如实记）：核对脚本里「后端臂」的匹配写成「臂标签后紧跟关键字」，对 `panic!` 形态的消息（臂标签之后还有一句前缀）不成立——修的只是匹配器，预期表与清单未动，修后只重跑断言、读数不重跑。第四轮跑完之后按定向复审 N-3 给交叉断言脚本的汇总加每条杀点的用例名、把左值收窄到 `left:` 行——断言逻辑一字未动（差异 `mut-r4-summary-fields.diff`），只重跑交叉断言（读 `.out`，不跑 cargo），仍 15 / 15、22 份对上

```bash
git -C /Users/hjx/workspace/lingtai worktree add --detach /private/tmp/lt-n16-mut <代码尖端>
cp -c -R /private/tmp/lt-n16-target /private/tmp/lt-n16-target-mut
python3 -I /tmp/lt-n16-ctrl/mut_run.py --dry-run
set -a; source /tmp/lt-n16-ctrl/pg.env; set +a
python3 -I /tmp/lt-n16-ctrl/mut_run.py --base
python3 -I /tmp/lt-n16-ctrl/mut_run.py --run
python3 -I /tmp/lt-n16-ctrl/mut_expect.py
```

| 编号 | 变异 | 落点 | 判据 |
|---|---|---|---|
| `M1` | 去掉重嵌块（回到基线行为） | `lingtai-memory/src/service.rs` | `domain`、`rest` |
| `M2` | 加回条件：拿事务前的行比 title / body，没变就不重嵌（有并发窗口的那一版） | `lingtai-memory/src/service.rs` | `domain`、`rest` |
| `M3` | 加上条件：status 没变就不重嵌（比错字段） | `lingtai-memory/src/service.rs` | `domain`、`rest` |
| `M4` | 嵌入失败上抛（?），回滚跟着失败 | `lingtai-memory/src/service.rs` | `domain`、`rest` |
| `M5` | 顺序：重嵌块挪回索引同步之前（修前的顺序） | `lingtai-memory/src/service.rs` | `domain` |
| `M6` | 事务前的读改成会触访问时刻的读 | `lingtai-memory/src/service.rs` | `domain` |
| `M7` | 重嵌调两次（第二次排在第一次成功之后——「恰一次」的取证） | `lingtai-memory/src/service.rs` | `domain` |
| `M8` | embed_memory 的取行改成会触访问时刻的读 | `lingtai-search/src/engine.rs` | `domain` |
| `M9` | SQLite 的 upsert_vector 空转 | `lingtai-store/src/sqlite/retrieval.rs` | `domain`、`rest` |
| `M10` | SQLite 的 rollback_memory 顺手清掉该行的向量 | `lingtai-store/src/sqlite/memories.rs` | `domain`、`rest` |
| `M11` | PG 的 upsert_vector 空转 | `lingtai-store/src/pg/retrieval.rs` | `domain` |
| `M12` | PG 的 rollback_memory 顺手清掉该行的向量 | `lingtai-store/src/pg/memories.rs` | `domain` |
| `M13` | 删掉回滚后的 sync_index（BM25 不再同步） | `lingtai-memory/src/service.rs` | `domain`、`rest_rollback` |
| `M14` | 顺序：重嵌块挪到审计事件之前（索引同步之后） | `lingtai-memory/src/service.rs` | `domain` |
| `M15` | 两次无条件调用（失败臂也调两次） | `lingtai-memory/src/service.rs` | `domain` |

判据命令（跑批器前置 `cargo test --no-fail-fast`，显式带 `CARGO_TARGET_DIR=/private/tmp/lt-n16-target-mut`）：

- `domain` = `cargo test -q -p lingtai-memory --test rollback_reembed`（1 个测试目标）
- `rest` = `cargo test -q -p lingtai-server --test serve rollback_reembed`（1 个测试目标）
- `rest_rollback` = `cargo test -q -p lingtai-server --test serve rollback`（1 个测试目标）

逐条判决（检出 `e2efbd38`；15 条变异、22 份判据读数；基线全绿（domain 7 passed、rest 1 passed、rest_rollback 3 passed））：

| 编号 | 判据 | 被杀用例 → 杀点（位置 / 断言消息 / 左值；每条杀点自带用例名——定向复审 N-3） |
|---|---|---|
| `M1` | domain | `reembeds_content_reverts`<br>`rollback_reembed.rs:244:9` assertion `left == right` failed: [sqlite] 正文回退：库内向量换成回退后文本的向量｜left `left: [0.6186274, 0.32843137]`<br>`backfills_the_vector_when_the_embedder_arrives_later`<br>`rollback_reembed.rs:404:9` assertion `left == right` failed: [sqlite] 回滚顺带补上向量｜left `left: []`<br>`syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:443:40` [sqlite] 回滚在嵌入端点回话之前就返回了：Ok(Memory { id: "01maess31che5cb14jdszpsvfv",…<br>`warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:505:9` assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本）｜left `left: []`<br>`reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:292:9` assertion `left == right` failed: [sqlite] 纯状态回退也重嵌恰一次｜left `left: []`<br>`reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:337:9` assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本）｜left `left: []` |
| `M1` | rest | `reembeds_over_rest`<br>`serve.rs:3219:5` assertion `left == right` failed: 回滚后重嵌的入参是回退后的正文｜left `left: Some("第二版正文内容")` |
| `M2` | domain | `reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:292:9` assertion `left == right` failed: [sqlite] 纯状态回退也重嵌恰一次｜left `left: []` |
| `M2` | rest | `reembeds_over_rest`<br>`serve.rs:3239:5` assertion `left == right` failed: 纯状态回退也重嵌恰一次｜left `left: []` |
| `M3` | domain | `warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:505:9` assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本）｜left `left: []`<br>`reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:337:9` assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本）｜left `left: []`<br>`reembeds_content_reverts`<br>`rollback_reembed.rs:244:9` assertion `left == right` failed: [sqlite] 正文回退：库内向量换成回退后文本的向量｜left `left: [0.6186274, 0.32843137]`<br>`backfills_the_vector_when_the_embedder_arrives_later`<br>`rollback_reembed.rs:404:9` assertion `left == right` failed: [sqlite] 回滚顺带补上向量｜left `left: []`<br>`syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:443:40` [sqlite] 回滚在嵌入端点回话之前就返回了：Ok(Memory { id: "01maesvkbcjx7a30y8w3th1rpp",… |
| `M3` | rest | `reembeds_over_rest`<br>`serve.rs:3219:5` assertion `left == right` failed: 回滚后重嵌的入参是回退后的正文｜left `left: Some("第二版正文内容")` |
| `M4` | domain | `reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:335:33` [sqlite] 嵌入失败不得让回滚失败：embeddings failed: 500 Internal Server Error: bod…<br>`warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:503:33` [sqlite] 维度守卫拒绝不得让回滚失败：vector dim 3 != store dims 2 (dims fixed at ope… |
| `M4` | rest | `reembeds_over_rest`<br>`serve.rs:3255:5` assertion `left == right` failed: 回滚不因嵌入失败而失败｜left `left: 500` |
| `M5` | domain | `syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:447:9` [sqlite] 嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步） |
| `M6` | domain | `reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:302:9` assertion `left == right` failed: [sqlite] 回滚与重嵌不触 last_accessed_at｜left `left: Some("2026-12-22T11:59:42.75810300…` |
| `M7` | domain | `reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:292:9` assertion `left == right` failed: [sqlite] 纯状态回退也重嵌恰一次｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…`<br>`reembeds_content_reverts`<br>`rollback_reembed.rs:249:9` assertion `left == right` failed: [sqlite] 正文回退：嵌入端点恰被调一次，入参是回退后的嵌入文本｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…`<br>`backfills_the_vector_when_the_embedder_arrives_later`<br>`rollback_reembed.rs:409:9` assertion `left == right` failed: [sqlite] 补向量恰调一次｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…` |
| `M8` | domain | `reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:302:9` assertion `left == right` failed: [sqlite] 回滚与重嵌不触 last_accessed_at｜left `left: Some("2026-12-22T12:00:59.50270700…` |
| `M9` | domain | `reembeds_content_reverts`<br>`rollback_reembed.rs:232:9` assertion `left == right` failed: [sqlite] 夹具前提：向量是改动后内容的｜left `left: []`<br>`warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:495:9` assertion `left == right` failed: [sqlite] 夹具前提｜left `left: []`<br>`backfills_the_vector_when_the_embedder_arrives_later`<br>`rollback_reembed.rs:404:9` assertion `left == right` failed: [sqlite] 回滚顺带补上向量｜left `left: []`<br>`reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:327:9` assertion `left == right` failed: [sqlite] 夹具前提｜left `left: []`<br>`reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:297:9` assertion `left == right` failed: [sqlite] 纯状态回退：向量不变｜left `left: []`<br>`syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:460:9` assertion `left == right` failed: [sqlite] 嵌入端点还扣着：向量仍是回退前内容的｜left `left: []` |
| `M9` | rest | `reembeds_over_rest`<br>`serve.rs:3208:5` assertion `left != right` failed: 夹具前提：两版正文的向量不同｜left `left: []` |
| `M10` | domain | `reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:342:9` assertion `left == right` failed: [sqlite] 嵌入失败：向量仍是回退前的｜left `left: []`<br>`warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:510:9` assertion `left == right` failed: [sqlite] 维度不符：向量仍是回退前的｜left `left: []`<br>`syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:460:9` assertion `left == right` failed: [sqlite] 嵌入端点还扣着：向量仍是回退前内容的｜left `left: []` |
| `M10` | rest | `reembeds_over_rest`<br>`serve.rs:3262:5` assertion `left == right` failed: 嵌入失败：向量不动｜left `left: []` |
| `M11` | domain | `backfills_the_vector_when_the_embedder_arrives_later`<br>`rollback_reembed.rs:404:9` assertion `left == right` failed: [pg] 回滚顺带补上向量｜left `left: []`<br>`warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:495:9` assertion `left == right` failed: [pg] 夹具前提｜left `left: []`<br>`syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:460:9` assertion `left == right` failed: [pg] 嵌入端点还扣着：向量仍是回退前内容的｜left `left: []`<br>`reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:327:9` assertion `left == right` failed: [pg] 夹具前提｜left `left: []`<br>`reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:297:9` assertion `left == right` failed: [pg] 纯状态回退：向量不变｜left `left: []`<br>`reembeds_content_reverts`<br>`rollback_reembed.rs:232:9` assertion `left == right` failed: [pg] 夹具前提：向量是改动后内容的｜left `left: []` |
| `M12` | domain | `warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:510:9` assertion `left == right` failed: [pg] 维度不符：向量仍是回退前的｜left `left: []`<br>`reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:342:9` assertion `left == right` failed: [pg] 嵌入失败：向量仍是回退前的｜left `left: []`<br>`syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:460:9` assertion `left == right` failed: [pg] 嵌入端点还扣着：向量仍是回退前内容的｜left `left: []` |
| `M13` | domain | `syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:447:9` [sqlite] 嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步） |
| `M13` | rest_rollback | `endpoint_restores_and_snapshots_current`<br>`serve.rs:1503:5` assertion `left == right` failed｜left `left: 0` |
| `M14` | domain | `syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`<br>`rollback_reembed.rs:456:9` assertion `left == right` failed: [sqlite] 嵌入端点还扣着：审计事件已经落库（实得 0）｜left `left: 0` |
| `M15` | domain | `reembed_failure_warns_and_keeps_the_rollback`<br>`rollback_reembed.rs:337:9` assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本）｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…`<br>`backfills_the_vector_when_the_embedder_arrives_later`<br>`rollback_reembed.rs:409:9` assertion `left == right` failed: [sqlite] 补向量恰调一次｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…`<br>`warns_when_the_vector_is_rejected_by_the_dims_guard`<br>`rollback_reembed.rs:505:9` assertion `left == right` failed: [sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本）｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…`<br>`reembeds_content_reverts`<br>`rollback_reembed.rs:249:9` assertion `left == right` failed: [sqlite] 正文回退：嵌入端点恰被调一次，入参是回退后的嵌入文本｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…`<br>`reembeds_status_only_reverts_without_changing_the_vector`<br>`rollback_reembed.rs:292:9` assertion `left == right` failed: [sqlite] 纯状态回退也重嵌恰一次｜left `left: ["标题甲\n\n正文甲：第一版的正文内容", "标题甲\n\n正文…` |

存活：无。

- [ ] **Step 3: 审查链**——任务审查（sonnet，只读）→ 整分支终审（opus）→ 一次修复波次 → 定向复审（opus）；改了 `crates/` 就在新尖端整批重跑 Step 1 ～ Step 5

控制者自查（一）——取证结构（`f1cc32d4`：「嵌入端点恰被调一次」排在向量断言之前，核心断言在哪个后端上都独自到不了）→ 任务审查（sonnet，只读；范围 `5c773b96..7112e946`，5 笔）：规格符合性 ✅、代码质量 ✅——0 Critical / 0 Important / 3 Minor（F-1 规格 §二-1「窗口不会留下旧向量」的推演有洞——与控制者自查（二）独立撞上同一条交错；F-2「explain 逐位相同」与探针 JSON 不符；F-3「与 edit 提案应用分支同序」不精确）→ 设计修订 R-16-8：回滚成功后**一律重嵌**、撤回条件判定（代码 `68dc684b`、文档 `3f65b76e`；补一条「写入时没配 embedder、之后配上——回滚顺带补向量」的用例）→ **整分支终审（opus，只读；范围 `22d12098..6a9c48a5`，9 笔）**：Approved with comments——0 Critical / 2 Important / 14 Minor（I-1 重嵌前置；I-2「向量留到下次回填」不成立）→ 逐条对码 → 一次修复波次（代码 `f6d3ffd2`、文档 `38651163`；裁定 R-16-9 ～ R-16-15；控制者自查（三）的两处计数笔并进）：重嵌挪到索引同步与审计事件之后，新增顺序与维度守卫两条矩阵用例，日志句与文档写准修正路径→ **定向复审（opus，只读；范围 `6a9c48a5..38651163`）**：修复波次 16 条全部处置、没有新的 Critical / Important——12 条在尖端上关闭、4 条按流程留到收口提交（C-4 / D-1 索引行 / D-2 实施计划 / D-4 testing 与 milestones；H-2 不采纳·成立），新提 8 条 Minor（裁定 R-16-18）→ 尾项全部处置：动测试文件的五条一笔（`e2efbd38`——顺序用例的轮询加 `biased` 并先落 sleep〔N-7〕、扣住期内补一条向量断言〔N-6〕、修正路径的措辞不过排他〔N-5〕、三处 rustdoc 压到三行〔N-8 / F-2〕），动文档的三条一笔（`f8635079`——N-5 的文档句、N-6 的规格描述、矩阵 PG 臂走 tantivy 的口径〔范围外观察〕），落在收口生成器与审查材料上的四条（N-1 / N-2 / N-3 / N-4）随收口提交与审查材料重出→ 变异第四轮与两道门在新尖端重跑（行为门 G1 不重跑——R-16-17）。三轮审查之后没有未处置的意见；留给你裁的在规格 §七。

- [ ] **Step 4: 门**（分支尖端；起跑前查机器负载与 PG 占用、错峰——实际经 `/tmp/lt-n16-ctrl/gate_run.sh <轮次标签>` 串行执行（全量门之后接 accept-m3），下面两块是它与 `accept_run.sh` 的全文；跑完 `python3 -I /tmp/lt-n16-ctrl/gate_collect.py <轮次标签>` 汇总成 `gate.json`）

```bash
#!/bin/bash
# 批 N 十六级：分支尖端上的门——全量门（test-all.sh）之后接 accept-m3（两者共用 PG 实例，须串行）。
# accept 段经 accept_run.sh 起：它补上验收脚本要的两样东西——工作树的 target 符号链接与运行时 LINGTAI_ACCEPT_PG_DSN
# （第一版脚本〔gate_run.v1-as-executed.sh〕直接起 accept，少这两样——仪器红一次，读数留档）。
# 用法：gate_run.sh <轮次标签>；读数落 /tmp/lt-n16-ctrl/{test-all,accept}-<标签>.{raw,out}
TAG="${1:?轮次标签}"
W=/private/tmp/lt-n16-wt; C=/tmp/lt-n16-ctrl; T=/private/tmp/lt-n16-target
cd "$W" || exit 1
export CARGO_TARGET_DIR="$T"
export LINGTAI_TEST_ALL_LOG="$C/test-all.log"
scripts/test-all.sh > "$C/test-all-$TAG.raw" 2>&1
echo "rc=$?" >> "$C/test-all-$TAG.raw"
"$C/accept_run.sh" "$TAG"
echo "gate $TAG done $(date +%H:%M:%S)" > "$C/gate-$TAG.done"
```

accept 段由上面的脚本调用——`accept_run.sh` 全文：

```bash
#!/bin/bash
# 批 N 十六级：accept-m3（全量门之后串行跑，两者共用 PG 实例）。
# 验收脚本把二进制写死成 $PWD/target/debug/lingtai——独立缓存（CARGO_TARGET_DIR）下把工作树的 target 做成指向缓存的
# 符号链接，跑完拆掉（/target 在 .gitignore 里，不进 git status）。
# LINGTAI_ACCEPT_PG_DSN 运行时取自本机不入库的 pg.env（与 scripts/test-all.sh 的 PGSEARCH 缺省值逐字相同），不进任何文件。
# 用法：accept_run.sh <轮次标签>；读数落 /tmp/lt-n16-ctrl/accept-<标签>.out
TAG="${1:?轮次标签}"
W=/private/tmp/lt-n16-wt; C=/tmp/lt-n16-ctrl; T=/private/tmp/lt-n16-target
[ -x "$T/debug/lingtai" ] || { echo "缺二进制 $T/debug/lingtai"; exit 2; }
if [ -e "$W/target" ] || [ -L "$W/target" ]; then echo "$W/target 已存在——先核它是什么，不覆盖"; exit 2; fi
ln -s "$T" "$W/target"
trap 'rm "$W/target"' EXIT
cd "$W" || exit 1
set -a; source "$C/pg.env"; set +a
LINGTAI_ACCEPT_PG_DSN="$LINGTAI_TEST_PGSEARCH_DSN" CARGO_TARGET_DIR="$T" scripts/accept-m3.sh > "$C/accept-$TAG.out" 2>&1
echo "rc=$?" >> "$C/accept-$TAG.out"
```

读数（`gate.json`——`gate_collect.py r4` 从落盘文件解析；起跑记录 `gate-r4.txt`）：

- 起跑：分支尖端 `f8635079`（代码尖端 `e2efbd38`），起跑瞬间宿主 load1 190.91。
- 全量门（`scripts/test-all.sh`）：ALL PASS，**2539 / 0 / 103**（通过 / 失败 / 测试目标；643 秒；四段 607 + 15 + 19 + 1）。
- test-all 起跑时的 WARN（如实记，门全程 0 败）：「宿主 load1=190.91 > 4」——这一轮起跑瞬间读到的是第四轮变异批（20:04 跑完）的余载——每条变异都产出新的测试二进制；起跑前只核了在跑的 cargo / rustc 进程 0 个与两个测试库空闲、没有等负载落下就起了门（如实记），约 90 秒后回落到 70 出头（20:06:54 128.76 → 20:07:09 108.24 → 20:07:24 87.72 → 20:07:39 70.74——`gate-r4.txt`）。余载的来源是推断、没有单独取证：系统的 syspolicyd〔新二进制的首次执行评估〕与 fseventsd〔文件事件〕在收尾；此后是门自己的负载（编译段的 rustc 与 hook 用例起的 node）。门全程 0 败、没有假红，没有重跑。门跑完后的复查（`gate-after-r4.txt`）：load1 8.30；`ps` 按 CPU 占用排前列的是 fseventsd、StorageManagementService、WindowServer、IMDPersistenceAgent、企业微信、Qianwen Helper (Renderer)、企业微信 Helper (Renderer)、contactsd——宿主的系统服务与别的应用，不是本会话起的进程（18 核；本会话起过的 cargo / rustc / lingtai 进程：没有残留）。
- test-all 起跑时的 WARN（如实记，门全程 0 败）：「PG 测试实例 lingtai% 库残留 7 条外部连接」——是别的会话或工具在 `lingtai_ui` / `lingtai_m73pg` / `lingtai_m81_ps` / `lingtai_m82p` 上的空闲连接，不是在跑的另一轮全量。门跑完后只读复查：起跑时报 7 条外部连接，复查时 9 条、全是 idle（lingtai_m73pg 1 / lingtai_m81_ps 1 / lingtai_m82p 1 / lingtai_ui 6）——`pgext.py`；两个测试库 `lingtai_tantivy` busy=0 adv=0、`lingtai_test` busy=0 adv=0（`pgbusy.py`；起跑前的读数在 `gate-r4.txt`）；读数 `gate-after-r4.txt`。
- accept-m3（`scripts/accept-m3.sh`，紧随其后串行跑）：ALL PASS（`accept-r4.out`）——SKIP(B PG 快照): pg_dump 不在 PATH——快照与灾备冒烟断言跳过（已核对启动 warn）。
- accept-m3 的第一次是**仪器红**（`accept-r1-instrument-red.bin-missing.out`：`FAIL(准备): serve-sqlite 3 次尝试均未就绪`，rc=1），不是回归：验收脚本把二进制写死成 `$PWD/target/debug/lingtai`，本批的缓存在检出之外（`CARGO_TARGET_DIR=/private/tmp/lt-n16-target`）、工作树里没有 `target`，serve 三次都没起来；并且起跑时没给 `LINGTAI_ACCEPT_PG_DSN`（段 B / C 被跳过）。补上两处后重跑（`accept-r2.out`）——经 `accept_run.sh`：把工作树的 `target` 做成指向缓存的符号链接、跑完拆掉（`/target` 在 `.gitignore` 里，不进 `git status`）；DSN 运行时取自本机不入库的 `pg.env`，与 `scripts/test-all.sh` 的 PGSEARCH 缺省值逐字相同，不进任何提交物；宿主无 psql，脚本自动落容器垫片。终审修复波次之后（`accept-r3.out`）与定向复审尾项之后（本节记档的门读数，`accept-r4.out`）在新尖端重跑的那两轮同样经它起。
- 本批的门在分支上跑过三轮：整分支终审之前一轮（分支尖端 `6a9c48a5`、代码尖端 `68dc684b`——全量门 2537 / 0 / 103〔`test-all-r1.raw`〕、accept-m3 ALL PASS〔`accept-r2.out`〕）与终审修复波次之后一轮（分支尖端 `38651163`、代码尖端 `f6d3ffd2`——全量门 2539 / 0 / 103〔`test-all-r3.raw`〕、accept-m3 ALL PASS〔`accept-r3.out`〕）留档不计；定向复审尾项动了测试文件，在新尖端重跑，上面记的是这一轮（不是为合并跑的）。
- 浏览器级全套不跑（本批不动 `static/`、UI 路由与 OAuth 授权流）；合并之后不重跑任何门。

- [ ] **Step 5: 收口**——规格 §六 / §七、里程碑两语行、testing 两语校准句、规格索引状态、账本终态段；**停在合并确认点**（不合并、不推送）

---

## 自检（落笔时；收口时由生成器重新装配——代码块逐字取自代码尖端 `e2efbd38`，文档块逐字取自 HEAD 的文档行，读数逐字取自落盘文件）

- **规格覆盖**：§二-1 一律重嵌 → Task 1；§二-2 失败语义 → Task 1（`rollback_reembed_failure_warns_and_keeps_the_rollback`、`rollback_warns_when_the_vector_is_rejected_by_the_dims_guard`）；§二-3 顺序 → Task 1 Step 3 / Step 10（`rollback_syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`）；§二-4 不动的东西、§二-5 行为变化范围 → Global Constraints；§四 领域层七条 → Task 1（五条在 Step 1 / Step 9、两条在 Step 10）、REST 一条 → Task 2、行为门 → Task 4 Step 1、变异 → Task 4 Step 2；架构 / api / deployment 随动 → Task 3。
- **占位扫描**：没有留待后补的占位；读数（行为门、变异判决、门）全部由生成器从落盘文件装配——变异与门的读数已在收口时装配（`g1-verdict.json`、`mut/summary.json`、`gate.json`）。
- **类型一致**：`WriteHooks::embed_memory(&self, id: &str) -> Result<()>`、`get_memory_quiet(id)`、`rollback_memory(id, version_no, actor)` 与 `crates/lingtai-memory/src/hooks.rs` / `crates/lingtai-store/src/views.rs` 一致；用例只经门面（`Lingtai::add` / `update` / `rollback` / `versions_of` / `embed_memory` / `set_status`）与 `lt.store.get_all_vectors()`。
- **反查**：`python3 -I /tmp/lt-n16-ctrl/plan_verify.py`——rust 代码块逐字存在于标签点名的提交的源文件、markdown 块逐字存在于 HEAD 的文档行，退出码 0 才落盘。

