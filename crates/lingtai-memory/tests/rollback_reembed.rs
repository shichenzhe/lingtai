//! 回滚后向量随之重算（规格 2026-12-22-rollback-reembed §四）：双后端等价矩阵
//! （SQLite / PG 同一断言集）。回滚成功后一律重嵌——内容回退时嵌入端点恰被调
//! 一次、入参是回退后的嵌入文本、库内向量换成它的；纯状态回退也调恰一次、向量
//! 不变；嵌入失败只告警、回滚照常成功；没配 embedder 空转。逐行断言带后端名，
//! 红了直接看得出是哪一臂。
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
