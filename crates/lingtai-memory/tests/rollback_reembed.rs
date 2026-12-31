//! 内容写后的重嵌（双后端等价矩阵：SQLite / PG 同一断言集，断言带后端名）：回滚（规格
//! 2026-12-22-rollback-reembed §四）与 edit 提案应用（规格
//! 2026-12-23-proposal-apply-reembed-order）写后重嵌、排在索引同步与审计事件之后；另有
//! 不重嵌的 deprecate 应用与失败臂等用例。重嵌落库时的内容比对与掉队向量的回填见规格
//! 2026-12-23-vector-content-hash（本文件末两条用例）。
use lingtai_llm::EmbedCfg;
use lingtai_memory::Lingtai;
use lingtai_memory::events::{
    EVENT_MEMORIES_ROLLED_BACK, EVENT_MEMORY_DEPRECATE_APPLIED, EVENT_MEMORY_EDIT_APPLIED,
};
use lingtai_search::index::MemFilter;
use lingtai_search::vector::Embedder;
use lingtai_store::backend::StoreBackend;
use lingtai_store::test_support::harness;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript, ProposalPatch};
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
        timeout_secs: None,
    })
    .unwrap()
}

/// [`embedder_for`] 那份配置的嵌入模型指纹（确定：同配置同指纹）——直调掉队扫描时传它。
fn fingerprint_of(base: &str) -> String {
    embedder_for(base).0.fingerprint()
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
        // 先读扣住时长 → 再记请求 → 最后置 hit：测试线程见到记录（或 hit）之后再改扣住
        // 时长，不会漏掉这一条请求的扣住时长；失败臂也要留下「确实打了端点」的痕迹
        let hold_ms = self.hold_ms.load(Ordering::SeqCst);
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
            .set_delay(Duration::from_millis(hold_ms))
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

/// 只改正文的 edit 提案补丁。
fn edit_patch(body: &str) -> ProposalPatch {
    ProposalPatch {
        title: None,
        body: Some(body.into()),
        tags: None,
        confidence: None,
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

/// `memory.edit_applied` 事件的条数（最近 10 条里数）。
async fn edit_applied_count(lt: &Lingtai) -> usize {
    lt.store
        .list_events_by_kind(EVENT_MEMORY_EDIT_APPLIED, 10)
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

/// 纯状态回退（归档 → 回滚到归档前的快照）不打嵌入端点：store 把回滚前那一行带出来，title / body
/// 与回滚后逐字相同——向量仍对得上内容，这一次嵌入调用省掉（此前一律重嵌恰一次：事务前的读当不了
/// 前像）；前提是这一行有向量行（没有向量行的纯状态回退照旧重嵌，见下一条）；内容没变，向量逐位
/// 不变；回滚不触访问时刻（矩阵）。
#[tokio::test]
async fn rollback_of_a_status_only_revert_skips_the_embedder_and_keeps_the_vector() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        lt.set_status(&id, MemoryStatus::Archived, "human:hjx", "人工归档", None)
            .await
            .unwrap();
        let target = last_snapshot(&lt, &id).await;
        emb.clear();
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.status, MemoryStatus::Active, "[{name}] 归档行已恢复");
        assert!(
            emb.texts().is_empty(),
            "[{name}] 纯状态回退：嵌入端点零调用（实得 {:?}）",
            emb.texts()
        );
        assert!(!emb.hit(), "[{name}] 纯状态回退：端点一次都没被打到");
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(T1)),
            "[{name}] 纯状态回退：向量行不动"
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

/// 没有向量行的纯状态回退不能跳过重嵌：写入时没配 embedder 的行没有向量行，归档再恢复
/// （title / body 逐字没变）——只比内容会说「向量仍对得上」，可这一行根本没有向量，跳过就是
/// 这一行在向量检索里不可见、`backfill_secs = 0` 的部署永远不会补。跳过要多一个前提
/// 「这一行有向量行」（`RolledBack::has_vector`，回滚事务内一条主键查询）：没有向量 →
/// 回滚顺带补上、嵌入恰一次、向量行落定（矩阵）。
#[tokio::test]
async fn rollback_of_a_status_only_revert_backfills_a_missing_vector() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, None).await;
        let id = lt.add(mem(T1)).await.unwrap().id;
        lt.set_status(&id, MemoryStatus::Archived, "human:hjx", "人工归档", None)
            .await
            .unwrap();
        assert!(
            lt.store.get_all_vectors().await.unwrap().is_empty(),
            "[{name}] 夹具前提：没配 embedder 时写入不留向量"
        );
        lt.set_embedder(Some(embedder_for(&server.uri())));
        let target = last_snapshot(&lt, &id).await;
        emb.clear();
        let out = lt.rollback(&id, target, "human:bob").await.unwrap();
        assert_eq!(out.status, MemoryStatus::Active, "[{name}] 归档行已恢复");
        assert_eq!(
            emb.texts(),
            [embed_text(T1)],
            "[{name}] 没有向量行的回退：嵌入恰一次"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(T1)),
            "[{name}] 没有向量行的回退：向量行补上"
        );
    }
}

/// 嵌入失败只告警：回滚照常成功、行内容已还原、`memories.rolled_back` 照落
/// 一条；向量仍是回退前的（行原本有向量——之后的 `lingtai embed` 回填按内容哈希认出
/// 它掉队才换，见 [`backfill_refreshes_stale_vectors_and_leaves_unhashed_ones`]）（矩阵）。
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

/// 写入时没配 embedder、之后配上了：内容回退顺带把向量补上（重嵌只属于 title / body 变了
/// 的回退；纯状态回退只在有向量行时才不打端点——见上面两条）（矩阵）。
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
        // 测试任务被饿死到端点回话之后才恢复时，这一轮先落到 sleep、回到循环条件退出，
        // 不会先轮询到已就绪的 rollback 而报出「回话之前就返回了」的误导性红（rollback
        // 此后没被再次轮询，扣住期内的读数照读；窗口守卫从循环退出后才起算）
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

/// edit 提案应用是同一种内容写，顺序与回滚同款：端点扣着不回话时索引已是提案内容、
/// `memory.edit_applied` 已落库、向量仍是应用前内容的，回话后向量才换（矩阵）。
#[tokio::test]
async fn proposal_apply_syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder() {
    let h = harness().await;
    let (server, emb) = mount().await;
    let before = ("标题甲", "正文甲 walrus：提案应用前的内容");
    let after = ("标题甲", "正文乙 zebra：提案应用后的内容");
    assert_ne!(
        text_vector(&embed_text(before)),
        text_vector(&embed_text(after))
    );
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, before).await;
        let proposal = lt
            .propose_edit(&id, &edit_patch(after.1), "agent", "via MCP")
            .await
            .unwrap();
        assert!(
            bm25_hits(&lt, "walrus", &id).await,
            "[{name}] 夹具前提：索引里是应用前的内容"
        );

        emb.clear();
        emb.hold_for(Duration::from_secs(5));
        let apply = lt.set_status(
            &proposal.id,
            MemoryStatus::Active,
            "human:bob",
            "ui: 批准",
            None,
        );
        tokio::pin!(apply);
        // 跑到嵌入端点被打到为止（`biased` + sleep 分支在前的理由见上一条用例的注释）
        while !emb.hit() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut apply => panic!("[{name}] 提案应用在嵌入端点回话之前就返回了：{out:?}"),
            }
        }
        let held_for = Instant::now();
        assert!(
            !bm25_hits(&lt, "walrus", &id).await,
            "[{name}] 嵌入端点还扣着：索引里已经没有应用前的内容（BM25 已同步）"
        );
        assert!(
            bm25_hits(&lt, "zebra", &id).await,
            "[{name}] 嵌入端点还扣着：索引里已是提案内容"
        );
        let applied = edit_applied_count(&lt).await;
        assert_eq!(
            applied, 1,
            "[{name}] 嵌入端点还扣着：审计事件已经落库（实得 {applied}）"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(before)),
            "[{name}] 嵌入端点还扣着：向量仍是应用前内容的"
        );
        // 窗口守卫：上面四次读必须在扣住期内读完——读不完说明机器太慢、读数不可信
        assert!(
            held_for.elapsed() < Duration::from_secs(4),
            "[{name}] 仪器：扣住期内没读完（{:?}）——放宽 hold 再跑",
            held_for.elapsed()
        );

        let out = apply.await.unwrap();
        assert_eq!(out.id, id, "[{name}] apply 返回目标行");
        assert_eq!(out.body, after.1, "[{name}] 应用已持久：正文已是提案内容");
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(after)),
            "[{name}] 端点回话后：向量换成提案内容的"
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

/// deprecate 提案应用不重嵌：装了 embedder 也不打端点——目标置 conflict、`memory.deprecate_applied`
/// 恰一条（重嵌只属于 edit 那一支；矩阵）。
#[tokio::test]
async fn deprecate_proposal_apply_never_calls_the_embedder() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        let proposal = lt
            .propose_deprecate(&id, "内容过时：已被新版本取代", "agent")
            .await
            .unwrap();
        emb.clear();
        let out = lt
            .set_status(
                &proposal.id,
                MemoryStatus::Active,
                "human:bob",
                "ui: 批准",
                None,
            )
            .await
            .unwrap();
        assert_eq!(out.id, id, "[{name}] apply 返回目标行");
        assert_eq!(
            out.status,
            MemoryStatus::Conflict,
            "[{name}] 弃置应用：目标置 conflict"
        );
        assert!(
            !emb.hit(),
            "[{name}] 弃置应用不重嵌：嵌入端点一次都没被打到"
        );
        let deprecated = lt
            .store
            .list_events_by_kind(EVENT_MEMORY_DEPRECATE_APPLIED, 10)
            .await
            .unwrap()
            .len();
        assert_eq!(
            deprecated, 1,
            "[{name}] memory.deprecate_applied 恰一条（实得 {deprecated}）"
        );
    }
}

/// 提案应用的重嵌失败只告警：应用照常成功（正文已是提案内容、索引已同步、审计事件照落），
/// 向量停在应用前的内容上——失败语义与回滚同口径（矩阵）。
#[tokio::test]
async fn proposal_apply_keeps_the_apply_when_the_reembed_fails() {
    let h = harness().await;
    let (server, emb) = mount().await;
    let before = ("标题甲", "正文甲 walrus：提案应用前的内容");
    let after = ("标题甲", "正文乙 zebra：提案应用后的内容");
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, before).await;
        let proposal = lt
            .propose_edit(&id, &edit_patch(after.1), "agent", "via MCP")
            .await
            .unwrap();
        emb.clear();
        emb.set_fail(true);
        let out = lt
            .set_status(
                &proposal.id,
                MemoryStatus::Active,
                "human:bob",
                "ui: 批准",
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("[{name}] 重嵌失败不该让应用失败：{e}"));
        emb.set_fail(false);
        assert_eq!(
            out.body, after.1,
            "[{name}] 重嵌失败：应用照常成功，正文已是提案内容"
        );
        assert!(
            bm25_hits(&lt, "zebra", &id).await,
            "[{name}] 重嵌失败：索引已同步"
        );
        assert_eq!(
            emb.texts(),
            [embed_text(after)],
            "[{name}] 失败臂确实打了嵌入端点（入参是应用后的文本）"
        );
        let applied = edit_applied_count(&lt).await;
        assert_eq!(
            applied, 1,
            "[{name}] 重嵌失败：审计事件照落（实得 {applied}）"
        );
        assert_eq!(
            vector_of(&lt, &id).await,
            text_vector(&embed_text(before)),
            "[{name}] 重嵌失败：向量仍是应用前内容的"
        );
    }
}

/// 内容写交错：回填重算掉队行的请求与写入面内联形态（`embed_memory`）各一次，都还扣在
/// 嵌入端点上时第二次内容写整个做完；放行后两份迟到的结果都不覆盖后写者内容的向量，回填不把
/// 输掉的这一次记成已嵌入、内联形态对调用方仍是 `Ok(())`。`--force` 重嵌（`reembed_step`）与
/// 内联形态再来一遍同样的交错。回填与 `--force` 之间不再有竞争——同一进程同一时刻只跑一次，
/// 另一条立即答 busy（见 backfill_matrix 的单飞用例），所以两段各与内联形态同时发（矩阵）。
#[tokio::test]
async fn a_late_reembed_does_not_overwrite_the_newer_contents_vector() {
    // 扣住时长：够第二次内容写（落库 + 一次不被扣的嵌入往返 + 落向量）做完即可——
    // 第一条请求拿到「扣住」的应答模板之后，端点对后续请求立刻回话
    const HOLD: Duration = Duration::from_secs(2);
    let h = harness().await;
    let (server, emb) = mount().await;
    let fp = fingerprint_of(&server.uri());
    let (v1, v2, v3) = (
        text_vector(&embed_text(T1)),
        text_vector(&embed_text(T2)),
        text_vector(&embed_text(T3)),
    );
    assert_ne!(v1, v2);
    assert_ne!(v2, v3, "夹具自检：两版内容的向量不同");
    assert_ne!(v1, v3, "夹具自检：第一版与第三版内容的向量不同");
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        assert_eq!(
            vector_of(&lt, &id).await,
            v1,
            "[{name}] 夹具前提：向量是第一版内容的"
        );
        let (t1, t2, t3) = (mem(T1), mem(T2), mem(T3));

        // ---- 第一段：回填重算掉队行 + 内联重嵌 同时在飞，第二次内容写抢先 ----
        // 第一次内容写（T2）：落库，向量停在第一版内容上——这一行自此掉队
        lt.update(&id, &t2, "human:hjx", "edit").await.unwrap();
        assert_eq!(
            lt.store.stale_vector_ids(10, &fp).await.unwrap(),
            vec![id.clone()],
            "[{name}] 夹具前提：内容已是第二版、向量还是第一版的——掉队"
        );
        // 回填重算它（读到 T2）；写入面内联形态的 `embed_memory` 同时再发一次（同样读到
        // T2）：两个请求都被端点扣住。按「端点已记录的请求数」等——两条都到了才放行后续请求
        emb.clear();
        emb.hold_for(HOLD);
        let run = lt.backfill_embeddings(10);
        tokio::pin!(run);
        let inline = lt.embed_memory(id.as_str());
        tokio::pin!(inline);
        while emb.texts().len() < 2 {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut run => panic!("[{name}] 回填的重算在端点被扣住期间就返回了：{out:?}"),
                out = &mut inline => panic!("[{name}] 内联重嵌在端点被扣住期间就返回了：{out:?}"),
            }
        }
        emb.hold_for(Duration::ZERO);

        // 扣住期间：第二次内容写（T3）落库并做完它的重嵌，向量换成 T3 的
        // （内联重嵌 = 门面 `embed_memory`，与 [`write_embedded`] 同款）
        lt.update(&id, &t3, "human:hjx", "edit").await.unwrap();
        tokio::time::timeout(HOLD * 2, lt.embed_memory(id.as_str()))
            .await
            .unwrap_or_else(|_| panic!("[{name}] 后写者的重嵌没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            vector_of(&lt, &id).await,
            v3,
            "[{name}] 扣住期间：后写者的向量已落"
        );

        // 放行（应答到了才返回）：两份迟到的 T2 向量都不覆盖它，回填那一次也不记成已嵌入
        let rep = tokio::time::timeout(HOLD * 2, &mut run)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 回填没能在扣住窗口内做完"))
            .unwrap();
        tokio::time::timeout(HOLD * 2, &mut inline)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 内联重嵌没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            vector_of(&lt, &id).await,
            v3,
            "[{name}] 迟到的重嵌不覆盖后写者内容的向量"
        );
        assert_eq!(
            (rep.embedded, rep.errors),
            (0, 0),
            "[{name}] 输掉的那一次重算不计入 embedded / errors（实得 embedded {} / errors {}）",
            rep.embedded,
            rep.errors
        );
        assert_eq!(
            (rep.stale, rep.skipped),
            (1, 1),
            "[{name}] 掉队扫描列出恰一行；输掉的那一次条件写跳过计一次（实得 stale {} / skipped {}）",
            rep.stale,
            rep.skipped
        );
        // 先发出的两次谁先到端点没有保证，只断言它们都是第二版内容；后写者的那一次在最后
        let texts = emb.texts();
        assert_eq!(
            texts.len(),
            3,
            "[{name}] 回填一次、内联一次、后写者一次，各恰一次"
        );
        assert!(
            texts[..2].iter().all(|t| t == &embed_text(T2)),
            "[{name}] 先发出的两次都读到第二版内容（实得 {texts:?}）"
        );
        assert_eq!(texts[2], embed_text(T3), "[{name}] 后写者的那一次在最后");

        // ---- 第二段：`--force` 重嵌 + 内联重嵌 同时在飞，第三次内容写抢先 ----
        // 回填已返回、单飞锁已释放；此刻行内容 T3、向量 v3。`reembed_step` 读到 T3，
        // 内联形态同时再发一次（同样读到 T3）：两个请求都被端点扣住
        emb.clear();
        emb.hold_for(HOLD);
        let force = lt.reembed_step(10, None);
        tokio::pin!(force);
        let inline = lt.embed_memory(id.as_str());
        tokio::pin!(inline);
        while emb.texts().len() < 2 {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut force => panic!("[{name}] --force 的重嵌在端点被扣住期间就返回了：{out:?}"),
                out = &mut inline => panic!("[{name}] 内联重嵌在端点被扣住期间就返回了：{out:?}"),
            }
        }
        emb.hold_for(Duration::ZERO);

        // 扣住期间：第三次内容写（回到 T1）落库并做完它的重嵌，向量换成 v1
        lt.update(&id, &t1, "human:hjx", "edit").await.unwrap();
        tokio::time::timeout(HOLD * 2, lt.embed_memory(id.as_str()))
            .await
            .unwrap_or_else(|_| panic!("[{name}] 后写者的重嵌没能在扣住窗口内做完（第二段）"))
            .unwrap();
        assert_eq!(
            vector_of(&lt, &id).await,
            v1,
            "[{name}] 扣住期间（第二段）：后写者的向量已落"
        );

        // 放行：迟到的 T3 向量不覆盖它；--force 那一次不计嵌入、计条件写跳过、照旧越过
        let force = tokio::time::timeout(HOLD * 2, &mut force)
            .await
            .unwrap_or_else(|_| panic!("[{name}] --force 的重嵌没能在扣住窗口内做完"))
            .unwrap();
        tokio::time::timeout(HOLD * 2, &mut inline)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 内联重嵌没能在扣住窗口内做完（第二段）"))
            .unwrap();
        assert_eq!(
            vector_of(&lt, &id).await,
            v1,
            "[{name}] 迟到的 --force 重嵌不覆盖后写者内容的向量"
        );
        assert_eq!(
            (force.report.embedded, force.report.errors),
            (0, 0),
            "[{name}] --force 一步里输掉的那一次不计入 embedded / errors（实得 embedded {} / errors {}）",
            force.report.embedded,
            force.report.errors
        );
        assert_eq!(
            force.report.skipped, 1,
            "[{name}] --force 一步里输掉的那一次同样计条件写跳过（实得 {}）",
            force.report.skipped
        );
        assert_eq!(
            force.report.stale, 0,
            "[{name}] --force 不扫掉队：stale 恒 0（实得 {}）",
            force.report.stale
        );
        assert_eq!(
            force.cursor.as_deref(),
            Some(format!("m:{id}").as_str()),
            "[{name}] --force 输掉的那一行照旧越过：游标推进到它之后"
        );
        let texts = emb.texts();
        assert_eq!(
            texts.len(),
            3,
            "[{name}] --force 一次、内联一次、后写者一次，各恰一次（实得 {texts:?}）"
        );
        assert!(
            texts[..2].iter().all(|t| t == &embed_text(T3)),
            "[{name}] 先发出的两次都读到第三版内容（实得 {texts:?}）"
        );
        assert_eq!(texts[2], embed_text(T1), "[{name}] 后写者的那一次在最后");
        let current = lt.store.get_memory_quiet(&id).await.unwrap().unwrap();
        assert_eq!(
            (current.title.as_deref(), current.body.as_str()),
            (Some(T1.0), T1.1),
            "[{name}] 行内容是第三次写的那一版"
        );
        assert!(
            lt.store
                .stale_vector_ids(100, &fp)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 向量对得上当前内容：不算掉队"
        );
    }
}

/// 掉队回填：带哈希的向量行在「重嵌失败之后内容变了」→ 回填重算它、条数进
/// `embedded`，第二轮零嵌入调用；没有哈希的行（存量行、直种的向量）同样的情形回填
/// 不碰；缺行照旧先补（矩阵）。
#[tokio::test]
async fn backfill_refreshes_stale_vectors_and_leaves_unhashed_ones() {
    let h = harness().await;
    let (server, emb) = mount().await;
    let fp = fingerprint_of(&server.uri());
    let (v1, v2, v3) = (
        text_vector(&embed_text(T1)),
        text_vector(&embed_text(T2)),
        text_vector(&embed_text(T3)),
    );
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        // 掉队行：带哈希的向量（给 T1 算的），之后嵌入端点失败期间内容改成 T2
        let stale = write_embedded(&lt, None, T1).await;
        emb.set_fail(true);
        lt.update(&stale, &mem(T2), "human:hjx", "edit")
            .await
            .unwrap();
        emb.set_fail(false);
        assert_eq!(
            vector_of(&lt, &stale).await,
            v1,
            "[{name}] 夹具前提：掉队行的向量停在改动前的内容上"
        );
        // 没有哈希的行：直种向量（存量行的形态），内容随后同样变了
        let plain = lt.add(mem(T1)).await.unwrap().id;
        lt.store
            .upsert_vector(&plain, 2, &[0.5, 0.5])
            .await
            .unwrap();
        emb.set_fail(true);
        lt.update(&plain, &mem(T2), "human:hjx", "edit")
            .await
            .unwrap();
        emb.set_fail(false);
        // 缺行：回填照旧先补
        let missing = lt.add(mem(T3)).await.unwrap().id;

        emb.clear();
        let rep = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (rep.embedded, rep.errors),
            (2, 0),
            "[{name}] 缺行一条 + 掉队一条（实得 embedded {} / errors {}）",
            rep.embedded,
            rep.errors
        );
        assert_eq!(
            emb.texts(),
            [embed_text(T3), embed_text(T2)],
            "[{name}] 先补缺行、再重算掉队行，各恰一次"
        );
        assert_eq!(vector_of(&lt, &missing).await, v3, "[{name}] 缺行补上");
        assert_eq!(
            vector_of(&lt, &stale).await,
            v2,
            "[{name}] 掉队行换成当前内容的向量"
        );
        assert_eq!(
            vector_of(&lt, &plain).await,
            vec![0.5, 0.5],
            "[{name}] 没有哈希的行：回填不碰"
        );
        assert!(
            lt.store
                .stale_vector_ids(100, &fp)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 不再有掉队行"
        );

        // 第二轮：零嵌入调用
        emb.clear();
        let again = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (
                again.embedded,
                again.errors,
                again.segments_embedded,
                again.segment_errors
            ),
            (0, 0, 0, 0),
            "[{name}] 第二轮零条目"
        );
        assert!(emb.texts().is_empty(), "[{name}] 第二轮没有打嵌入端点");
    }
}

/// 缺行段的条件写跳过可读：一行没有向量，回填列出它、嵌入请求被扣住期间行被改写、
/// 后写者的内联重嵌先做完——放行后迟到的向量不覆盖后写者的，这一次计条件写跳过、
/// 不计嵌入；下一轮四个计数全 0（矩阵）。
#[tokio::test]
async fn a_missing_row_rewritten_during_backfill_is_skipped_not_counted() {
    // 扣住时长：够后写者的内容写与不被扣的内联重嵌做完即可——第一条请求拿到
    // 「扣住」的应答模板之后，端点对后续请求立刻回话
    const HOLD: Duration = Duration::from_secs(2);
    let h = harness().await;
    let (server, emb) = mount().await;
    let (v1, v2) = (text_vector(&embed_text(T1)), text_vector(&embed_text(T2)));
    assert_ne!(v1, v2, "夹具自检：两版内容的向量不同");
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        // 缺行：写入路径不产记忆向量（`lt.add` 自己不嵌）
        let id = lt.add(mem(T1)).await.unwrap().id;
        assert!(
            vector_of(&lt, &id).await.is_empty(),
            "[{name}] 夹具前提：该行没有向量"
        );

        // 回填列出它（读到 T1），嵌入请求被端点扣住
        emb.clear();
        emb.hold_for(HOLD);
        let run = lt.backfill_embeddings(10);
        tokio::pin!(run);
        while emb.texts().is_empty() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut run => panic!("[{name}] 回填的嵌入在端点被扣住期间就返回了：{out:?}"),
            }
        }
        emb.hold_for(Duration::ZERO);

        // 扣住期间：第二次内容写（T2）落库并做完它的内联重嵌，向量换成 T2 的
        lt.update(&id, &mem(T2), "human:hjx", "edit").await.unwrap();
        tokio::time::timeout(HOLD * 2, lt.embed_memory(id.as_str()))
            .await
            .unwrap_or_else(|_| panic!("[{name}] 后写者的重嵌没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            vector_of(&lt, &id).await,
            v2,
            "[{name}] 扣住期间：后写者的向量已落"
        );

        // 放行：迟到的 T1 向量条件写跳过（内容已变）——计入 skipped、不计嵌入
        let rep = tokio::time::timeout(HOLD * 2, &mut run)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 回填没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            vector_of(&lt, &id).await,
            v2,
            "[{name}] 迟到的向量不覆盖后写者内容的"
        );
        assert_eq!(
            (rep.embedded, rep.errors, rep.skipped, rep.stale),
            (0, 0, 1, 0),
            "[{name}] 缺行段的条件写跳过只计 skipped（实得 embedded {} / errors {} / skipped {} / stale {}）",
            rep.embedded,
            rep.errors,
            rep.skipped,
            rep.stale
        );

        // 再跑一轮：向量在场且对得上内容，四个计数全 0
        emb.clear();
        let again = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (again.embedded, again.errors, again.skipped, again.stale),
            (0, 0, 0, 0),
            "[{name}] 第二轮四个计数全 0"
        );
        assert!(emb.texts().is_empty(), "[{name}] 第二轮没有打嵌入端点");
    }
}

/// embedder 中途被摘掉不算跳过：两行缺向量，第一行（id 序在前）的嵌入请求被
/// 扣住期间 `set_embedder(None)`——第一行已带着 embedder 句柄在飞，条件写照落
/// （embedded=1）；第二行 `Ok(None)` 空转，不计嵌入也不计跳过，行仍缺向量
/// 留给下一轮（矩阵）。
#[tokio::test]
async fn a_row_listed_before_the_embedder_was_removed_is_left_for_the_next_round() {
    const HOLD: Duration = Duration::from_secs(2);
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let first = lt.add(mem(T1)).await.unwrap().id;
        let second = lt.add(mem(T3)).await.unwrap().id;

        // 回填列出两行，第一行的嵌入请求先到、被端点扣住
        emb.clear();
        emb.hold_for(HOLD);
        let run = lt.backfill_embeddings(10);
        tokio::pin!(run);
        while emb.texts().is_empty() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut run => panic!("[{name}] 回填的嵌入在端点被扣住期间就返回了：{out:?}"),
            }
        }
        // 第一行的请求在飞：此刻摘掉 embedder，第二行取不到句柄（`Ok(None)`）
        lt.set_embedder(None);
        emb.hold_for(Duration::ZERO);

        let rep = tokio::time::timeout(HOLD * 2, &mut run)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 回填没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            (rep.embedded, rep.errors, rep.skipped),
            (1, 0, 0),
            "[{name}] 第一行条件写照落；第二行 Ok(None) 不算跳过（实得 embedded {} / errors {} / skipped {}）",
            rep.embedded,
            rep.errors,
            rep.skipped
        );
        assert_eq!(
            vector_of(&lt, &first).await,
            text_vector(&embed_text(T1)),
            "[{name}] 第一行已带上向量"
        );
        assert!(
            vector_of(&lt, &second).await.is_empty(),
            "[{name}] 第二行仍缺向量，留给下一轮"
        );
        assert_eq!(
            emb.texts(),
            [embed_text(T1)],
            "[{name}] 只有第一行打了嵌入端点"
        );
    }
}

/// 造一条活段（可入索引、无向量）的 NewTranscript；owner/machine/project/agent
/// 与 backfill_matrix 同款，session_id 与正文由调用方区分。
fn seg_input(session_id: &str, content: &str) -> NewTranscript {
    NewTranscript {
        owner: "o1".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: session_id.into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted: false,
    }
}

/// 会话段一路 embedder 中途被摘掉不算跳过：两条缺向量的活段（库里没有记忆行，
/// 缺行 / 掉队两路扫描皆空），第一条的嵌入请求被扣住期间 `set_embedder(None)`
/// ——第一条已带着 embedder 句柄在飞，条件写照落（segments_embedded=1）；第二条
/// 不再打端点、不计 skipped，仍缺向量留给下一轮（矩阵）。
#[tokio::test]
async fn a_segment_listed_before_the_embedder_was_removed_is_left_for_the_next_round() {
    const HOLD: Duration = Duration::from_secs(2);
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        // 没配 embedder 时采两条活段（采集写路径的向量路空转——段向量只由
        // 回填或配了 embedder 的采集产生），再挂 embedder 跑回填
        let (_dir, lt) = open(b, None).await;
        let first = lt
            .capture_transcript(&seg_input("seg-hold", "会话段正文甲：被扣住的第一条"))
            .await
            .unwrap()
            .record
            .id;
        let second = lt
            .capture_transcript(&seg_input("seg-next", "会话段正文乙：留给下一轮的第二条"))
            .await
            .unwrap()
            .record
            .id;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 回填的会话段一路列出两行，第一行的嵌入请求先到、被端点扣住
        emb.clear();
        emb.hold_for(HOLD);
        let run = lt.backfill_embeddings(10);
        tokio::pin!(run);
        while emb.texts().is_empty() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut run => panic!("[{name}] 回填的嵌入在端点被扣住期间就返回了：{out:?}"),
            }
        }
        // 第一行的请求在飞：此刻摘掉 embedder，第二条取不到句柄——不是被跳过
        lt.set_embedder(None);
        emb.hold_for(Duration::ZERO);

        let rep = tokio::time::timeout(HOLD * 2, &mut run)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 回填没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            (rep.segments_embedded, rep.segment_errors, rep.skipped),
            (1, 0, 0),
            "[{name}] 第一条条件写照落；第二条 embedder 没了不算跳过（实得 {} / {} / {}）",
            rep.segments_embedded,
            rep.segment_errors,
            rep.skipped
        );
        assert_eq!(
            emb.texts().len(),
            1,
            "[{name}] 端点恰收到一次请求（第二条不再打端点）"
        );
        let still_missing: Vec<String> = lt
            .store
            .transcripts_without_vector(None, 50)
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(
            still_missing,
            vec![second.clone()],
            "[{name}] 第二条仍缺向量，留给下一轮"
        );
        assert_ne!(first, second, "仪器：两条段行 id 不同");
    }
}

/// 会话段的条件写跳过：一条缺向量的活段被回填列出、嵌入请求被扣住期间按同会话
/// 键重采（upsert 是 DELETE+INSERT 换 id，旧行物理删除——重采自身的嵌入请求同样
/// 被扣住，两份都到端点后才放行）；放行后迟到的旧 id 向量对不活行不落——计条件
/// 写跳过、不计嵌入（矩阵）。
#[tokio::test]
async fn a_segment_gone_while_embedding_is_skipped_not_counted() {
    const HOLD: Duration = Duration::from_secs(2);
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        // 没配 embedder 时采一条活段（缺向量），再挂 embedder 跑回填
        let (_dir, lt) = open(b, None).await;
        let old = lt
            .capture_transcript(&seg_input("seg-gone", "会话段正文丙：重采前的旧内容"))
            .await
            .unwrap()
            .record
            .id;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 回填列出它（读到旧内容），嵌入请求被端点扣住
        emb.clear();
        emb.hold_for(HOLD);
        let run = lt.backfill_embeddings(10);
        tokio::pin!(run);
        while emb.texts().is_empty() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut run => panic!("[{name}] 回填的嵌入在端点被扣住期间就返回了：{out:?}"),
            }
        }

        // 扣住期间按同会话键重采：旧行物理删除（换新 id）；重采自身的内联段嵌入
        // 请求同样被扣住——两份请求都到端点（第二份到了即旧行已删除、新行已落）
        let re_input = seg_input("seg-gone", "会话段正文丙：重采后的新内容");
        let recapture = lt.capture_transcript(&re_input);
        tokio::pin!(recapture);
        while emb.texts().len() < 2 {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut recapture => panic!("[{name}] 重采在端点被扣住期间就返回了：{out:?}"),
            }
        }
        emb.hold_for(Duration::ZERO);

        // 放行：两份应答都到——重采的内联嵌入给新行落向量；回填那份迟到的旧 id
        // 向量对不活行不落，计 skipped、不计 segments_embedded
        let up = tokio::time::timeout(HOLD * 2, &mut recapture)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 重采没能在扣住窗口内做完"))
            .unwrap();
        assert_ne!(
            up.record.id, old,
            "[{name}] 重采换 id：旧行物理删除、新行另起"
        );
        let rep = tokio::time::timeout(HOLD * 2, &mut run)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 回填没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            (rep.segments_embedded, rep.segment_errors, rep.skipped),
            (0, 0, 1),
            "[{name}] 段行的条件写跳过只计 skipped（实得 {} / {} / {}）",
            rep.segments_embedded,
            rep.segment_errors,
            rep.skipped
        );
        let texts = emb.texts();
        assert_eq!(
            texts.len(),
            2,
            "[{name}] 回填一次、重采的内联嵌入一次，各恰一次（实得 {texts:?}）"
        );
        assert_eq!(
            texts[0], "会话段正文丙：重采前的旧内容",
            "[{name}] 先到的是旧行"
        );
        assert_eq!(
            texts[1], "会话段正文丙：重采后的新内容",
            "[{name}] 后到的是重采"
        );
    }
}
