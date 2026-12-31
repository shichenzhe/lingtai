//! 归档行恢复转移经服务层与门面：期望值透传给 store（相符恢复、过期 `Stale` 且什么都不落）、
//! 负数 → `Invalid`、不带期望值的 `restore_archived` 不比对；向量照回滚那段判定——这一行有
//! 向量行就不打嵌入端点（恢复不动内容），没有向量行的恢复后补上（矩阵：SQLite / PG 同一断言集）。
use lingtai_llm::EmbedCfg;
use lingtai_memory::Lingtai;
use lingtai_memory::events::{EVENT_MEMORIES_RESTORED, EVENT_MEMORIES_ROLLED_BACK};
use lingtai_search::vector::Embedder;
use lingtai_store::backend::StoreBackend;
use lingtai_store::test_support::harness;
use lingtai_types::model::*;
use serde_json::json;
use std::sync::{Arc, Mutex};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Respond, ResponseTemplate};

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// 建行（给定状态）。
async fn add(lt: &Lingtai, status: MemoryStatus) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:default".into(),
        title: Some("恢复转移的夹具标题".into()),
        body: "恢复转移的夹具正文，长度足够".into(),
        confidence: 0.5,
        status,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// active → 人工归档 → 归档后编辑一次：链上两条（v1 = 归档前的 active 行、v2 = 编辑前的归档行）。
async fn archived_with_post_archive_edit(lt: &Lingtai) -> Memory {
    let m = add(lt, MemoryStatus::Active).await;
    lt.set_status(
        &m.id,
        MemoryStatus::Archived,
        "human:alice",
        "人工归档",
        None,
    )
    .await
    .unwrap();
    let archived = lt.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    lt.update(
        &m.id,
        &NewMemory {
            type_: archived.type_.clone(),
            scope: archived.scope.clone(),
            title: Some("归档后改的标题".into()),
            body: archived.body.clone(),
            confidence: archived.confidence,
            status: MemoryStatus::Archived,
            tags: archived.tags.clone(),
            sources: archived.sources.clone(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: Some(archived.occurred_at.clone()),
            pinned: Some(archived.pinned),
        },
        "human:alice",
        "edit via PATCH",
    )
    .await
    .unwrap();
    m
}

async fn restored_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind(EVENT_MEMORIES_RESTORED, 10)
        .await
        .unwrap()
}

async fn rolled_back_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10)
        .await
        .unwrap()
}

async fn chain_len(lt: &Lingtai, id: &str) -> usize {
    lt.store.list_versions(id).await.unwrap().len()
}

/// 期望值透传、负数 Invalid、不带期望值不比对；恢复只翻状态位（归档后的编辑不撤回）；不落
/// `memories.rolled_back`（那是回滚的留痕）。
#[tokio::test]
async fn restore_with_expectation_passes_the_expectation_down_and_refuses_negative_values() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = archived_with_post_archive_edit(&lt).await;
    assert_eq!(chain_len(&lt, &m.id).await, 2, "夹具：链上两条");
    let before = lt.store.get_memory_quiet(&m.id).await.unwrap();

    // 过期：声明的仍是编辑之前那条链的最新号
    let err = lt
        .restore_archived_with_expectation(&m.id, "human:bob", Some(1))
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))),
        "过期的期望值应是 Stale：{err:#}"
    );
    assert!(
        format!("{err:#}").contains("latest version is 2, expected 1"),
        "Stale 文案带实得值与期望值：{err:#}"
    );
    assert_eq!(
        lt.store.get_memory_quiet(&m.id).await.unwrap(),
        before,
        "行不动"
    );
    assert_eq!(chain_len(&lt, &m.id).await, 2, "版本链不动");
    assert!(restored_events(&lt).await.is_empty(), "不落事件");

    // 相符：恢复照常——只翻状态位，归档后改的标题还在
    let out = lt
        .restore_archived_with_expectation(&m.id, "human:bob", Some(2))
        .await
        .unwrap_or_else(|e| panic!("期望值相符则恢复：{e:#}"));
    assert_eq!(out.status, MemoryStatus::Active, "期望值相符则恢复");
    assert_eq!(
        out.title.as_deref(),
        Some("归档后改的标题"),
        "恢复不撤回归档后的编辑"
    );
    assert_eq!(
        restored_events(&lt).await.len(),
        1,
        "恰落一条 memories.restored"
    );
    assert!(
        rolled_back_events(&lt).await.is_empty(),
        "恢复不是回滚：不落 memories.rolled_back"
    );

    // 负数：请求写错了，不是视图过期
    let err = lt
        .restore_archived_with_expectation(&m.id, "human:bob", Some(-1))
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "负数应是 Invalid：{err:#}"
    );
    assert!(
        format!("{err:#}")
            .contains("expected_latest_version must be a version number (>= 0), got -1"),
        "Invalid 文案与回滚同句：{err:#}"
    );

    // 不带期望值：不比对（再归档一次后恢复）
    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "再归档", None)
        .await
        .unwrap();
    let out = lt.restore_archived(&m.id, "human:carol").await.unwrap();
    assert_eq!(out.status, MemoryStatus::Active, "不带期望值照常恢复");
    let evs = restored_events(&lt).await;
    assert_eq!(evs.len(), 2, "两次恢复两条");
    // 列表最新在前：第二条恢复（carol）在最上
    let second = evs
        .iter()
        .find(|e| e.actor == "human:carol")
        .expect("第二次恢复的事件");
    assert_eq!(
        second.payload,
        json!({ "memory_id": m.id, "from_status": "archived", "to_status": "active" }),
        "payload 恰三键"
    );
}

// ---- 向量：有向量行不打端点、没有向量行的恢复后补上 ----

fn embedder_for(base: &str) -> Embedder {
    Embedder::new(&EmbedCfg {
        base_url: base.to_string(),
        model: "test-embed-model".to_string(),
        api_key: None,
        dims: None,
        query_prefix: None,
        timeout_secs: None,
    })
    .unwrap()
}

/// 文本 → 二维向量（夹具与断言共用同一函数——期望值字面可算，不依赖被测代码）。
fn text_vector(text: &str) -> [f32; 2] {
    let sum: u32 = text.bytes().map(u32::from).sum();
    let len = text.chars().count() as u32;
    [
        0.25 + (sum % 128) as f32 / 255.0,
        0.25 + (len % 128) as f32 / 255.0,
    ]
}

/// 「按文本算向量」的嵌入端点：按 [`text_vector`] 应答，按调用顺序记下每次嵌入的文本。
#[derive(Clone, Default)]
struct TextEmbeddings {
    texts: Arc<Mutex<Vec<String>>>,
}

impl TextEmbeddings {
    fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.texts.lock().unwrap().clear();
    }
}

impl Respond for TextEmbeddings {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let text = request
            .body_json::<serde_json::Value>()
            .expect("嵌入请求体是 JSON")["input"][0]
            .as_str()
            .expect("嵌入请求的 input[0] 是字符串")
            .to_string();
        self.texts.lock().unwrap().push(text.clone());
        ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": text_vector(&text).to_vec()}]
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

const TITLE: &str = "恢复转移的向量夹具标题";
const BODY: &str = "恢复转移的向量夹具正文：第一版";

/// 嵌入文本（title + 空行 + body）——字面拼出，不走被测代码。
fn embed_text() -> String {
    format!("{TITLE}\n\n{BODY}")
}

/// 开一份带 embedder 的门面；返回的 TempDir 须先于 `lt` 绑定（后声明者先丢弃——库先关、目录后删）。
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

/// 该行库内的向量；没有向量行时返回空向量。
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

/// 建行（active）、按写路径的口径重嵌、再人工归档。
async fn archived_embedded_row(lt: &Lingtai) -> String {
    let id = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:default".into(),
            title: Some(TITLE.into()),
            body: BODY.into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap()
        .id;
    lt.embed_memory(&id).await.unwrap();
    lt.set_status(&id, MemoryStatus::Archived, "human:hjx", "人工归档", None)
        .await
        .unwrap();
    id
}

/// 有向量行的恢复不打嵌入端点：恢复不动内容、向量仍对得上内容；向量行不动；恢复与重嵌不触
/// `last_accessed_at`（矩阵）。
#[tokio::test]
async fn restore_of_a_row_with_a_vector_skips_the_embedder_and_keeps_the_vector() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = archived_embedded_row(&lt).await;
        assert!(
            !vector_of(&lt, &id).await.is_empty(),
            "[{name}] 夹具前提：写入时已有向量"
        );
        emb.clear();
        let out = lt.restore_archived(&id, "human:bob").await.unwrap();
        assert_eq!(out.status, MemoryStatus::Active, "[{name}] 归档行已恢复");
        assert!(
            emb.texts().is_empty(),
            "[{name}] 有向量行的恢复：嵌入端点零调用（实得 {:?}）",
            emb.texts()
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text()),
            "[{name}] 向量行不动"
        );
        assert_eq!(
            lt.store
                .get_memory_quiet(&id)
                .await
                .unwrap()
                .unwrap()
                .last_accessed_at,
            None,
            "[{name}] 恢复与重嵌不触 last_accessed_at"
        );
    }
}

/// 没有向量行的恢复补上向量：写入时没配 embedder 的行归档再恢复——嵌入恰一次、向量行落定
/// （矩阵）。
#[tokio::test]
async fn restore_of_a_row_without_a_vector_backfills_the_vector() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, None).await;
        let id = archived_embedded_row(&lt).await;
        assert!(
            lt.store.get_all_vectors().await.unwrap().is_empty(),
            "[{name}] 夹具前提：没配 embedder 时写入不留向量"
        );
        lt.set_embedder(Some(embedder_for(&server.uri())));
        emb.clear();
        let out = lt.restore_archived(&id, "human:bob").await.unwrap();
        assert_eq!(out.status, MemoryStatus::Active, "[{name}] 归档行已恢复");
        assert_eq!(
            emb.texts(),
            [embed_text()],
            "[{name}] 没有向量行的恢复：嵌入恰一次"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text()),
            "[{name}] 没有向量行的恢复：向量行补上"
        );
    }
}
