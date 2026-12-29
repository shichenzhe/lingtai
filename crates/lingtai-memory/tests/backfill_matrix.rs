//! 缺行回填与强制重嵌的编排面：双后端等价矩阵（SQLite / PG 同一断言集）。
//! 回填与重嵌的编排代码本身不分后端，分后端的只有它调用的存储契约
//! （`transcripts_without_vector` / `memory_ids_after` / 向量写入——契约面在
//! lingtai-store 的 dual_tests 逐条双后端验过）；这里验的是整条链在两后端
//! 上读数一致。逐行断言都带后端名，红了直接看得出是哪一臂。
//! 另有编排面的两条进程内状态：毒行按轮退避（嵌入恒失败的行按失败次数跳轮）
//! 与回填的单飞（同一时刻只跑一次）。

use lingtai_llm::EmbedCfg;
use lingtai_memory::Lingtai;
use lingtai_search::engine::BackfillReport;
use lingtai_search::vector::Embedder;
use lingtai_store::test_support::harness;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript};
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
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

/// 「任意文本恒回 `[0.9, 0.1]`」的旧模型。
async fn old_model() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [0.9, 0.1]}]
        })))
        .mount(&server)
        .await;
    server
}

/// 新模型：第 n 次调用返回 `[n / 100, 0.5]`——库内向量值即「新模型的第
/// 几次调用」，可据此断言覆盖与调用次数。
#[derive(Clone, Debug)]
struct CountingEmbeddings(Arc<AtomicUsize>);
impl Respond for CountingEmbeddings {
    fn respond(&self, _request: &wiremock::Request) -> ResponseTemplate {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [n as f32 / 100.0, 0.5]}]
        }))
    }
}

/// 矩阵用的一条 active semantic 记忆（标题与正文按序号各不相同）。
fn matrix_memory(i: usize) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some(format!("矩阵记忆{i}")),
        body: format!("矩阵正文编号 {i}，各不相同"),
        confidence: 0.9,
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

/// [`matrix_memory`] 的嵌入文本（title + 空行 + body，字面拼出，不走被测代码）。
fn matrix_embed_text(i: usize) -> String {
    format!("矩阵记忆{i}\n\n矩阵正文编号 {i}，各不相同")
}

/// 「按输入文本分流」的嵌入端点：`poison` 集合命中的输入恒回 400（毒行——内容被
/// 端点拒的那种：只有 4xx 里与内容有关的那几类才记账退避），`outage` 打开时对
/// 所有输入回 500（端点宕机 / 5xx——每轮照旧重试、不进退避），其余回 `[0.9, 0.1]`；
/// `hold_ms` 大于零时扣住应答（单飞那一支）；`texts` 按序记下每次请求的输入文本
/// （失败臂也记）。
#[derive(Clone, Debug, Default)]
struct RoutedEmbeddings {
    texts: Arc<Mutex<Vec<String>>>,
    poison: Arc<Mutex<HashSet<String>>>,
    outage: Arc<AtomicBool>,
    hold_ms: Arc<AtomicU64>,
}

impl RoutedEmbeddings {
    fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }

    /// 每一臂开头清账：记录、毒行集合、宕机开关、扣住时长都归零（两臂共用一个端点）。
    fn reset(&self) {
        self.texts.lock().unwrap().clear();
        self.poison.lock().unwrap().clear();
        self.outage.store(false, Ordering::SeqCst);
        self.hold_ms.store(0, Ordering::SeqCst);
    }

    fn set_outage(&self, on: bool) {
        self.outage.store(on, Ordering::SeqCst);
    }

    fn set_poison(&self, text: &str, on: bool) {
        let mut poison = self.poison.lock().unwrap();
        if on {
            poison.insert(text.to_string());
        } else {
            poison.remove(text);
        }
    }

    fn hold_for(&self, d: Duration) {
        self.hold_ms.store(d.as_millis() as u64, Ordering::SeqCst);
    }
}

impl Respond for RoutedEmbeddings {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let text = request
            .body_json::<serde_json::Value>()
            .expect("嵌入请求体是 JSON")["input"][0]
            .as_str()
            .expect("嵌入请求的 input[0] 是字符串")
            .to_string();
        // 先读扣住时长再记请求：测试线程见到记录之后再改扣住时长，不影响这一条
        let hold_ms = self.hold_ms.load(Ordering::SeqCst);
        self.texts.lock().unwrap().push(text.clone());
        if self.outage.load(Ordering::SeqCst) {
            return ResponseTemplate::new(500);
        }
        if self.poison.lock().unwrap().contains(&text) {
            return ResponseTemplate::new(400);
        }
        ResponseTemplate::new(200)
            .set_body_json(json!({
                "data": [{"index": 0, "embedding": [0.9, 0.1]}]
            }))
            .set_delay(Duration::from_millis(hold_ms))
    }
}

async fn mount_routed(emb: &RoutedEmbeddings) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(emb.clone())
        .mount(&server)
        .await;
    server
}

/// 等到端点记下第一条请求（`run` 被扣住期间就返回是仪器的错，直接 panic）；
/// 总期限 [`HOLD`] × 2——第一条永远打不到端点时是红而不是挂死。
const HOLD: Duration = Duration::from_secs(2);

async fn wait_until_held<F: std::future::Future>(
    emb: &RoutedEmbeddings,
    run: &mut std::pin::Pin<&mut F>,
    name: &str,
) where
    F::Output: std::fmt::Debug,
{
    let deadline = tokio::time::Instant::now() + HOLD * 2;
    while emb.texts().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "[{name}] 仪器：被扣住的调用没在窗口内打到端点"
        );
        tokio::select! {
            biased;
            _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            out = &mut *run => panic!("[{name}] 被扣住的调用在端点放行前就返回了：{out:?}"),
        }
    }
}
/// 缺行回填补齐记忆与活段（不可信段、PDF 分块键段不补）、幂等；缺行回填
/// 不动没掉队的已有向量；强制重嵌按 batch 分步、游标续跑到尾恰好全库不重不漏，
/// 向量被新模型覆盖；全程不留占位行。
#[tokio::test]
async fn backfill_and_reembed_matrix_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();

        for i in 0..3 {
            lt.add(matrix_memory(i)).await.unwrap();
        }
        let nt = |session_id: &str, untrusted: bool| NewTranscript {
            owner: "o1".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: format!("矩阵段正文 {session_id}"),
            untrusted,
        };
        let mut live = Vec::new();
        for s in ["s-b", "s-a", "s-c"] {
            live.push(
                lt.capture_transcript(&nt(s, false))
                    .await
                    .unwrap()
                    .record
                    .id,
            );
        }
        let skipped = [
            lt.capture_transcript(&nt("s-untrusted", true))
                .await
                .unwrap()
                .record
                .id,
            lt.capture_transcript(&nt("doc-a-p001-w001", false))
                .await
                .unwrap()
                .record
                .id,
        ];
        live.sort();

        // 前提：全库无向量；缺向量的可入索引段恰是三个活段
        assert!(
            lt.store.get_all_vectors().await.unwrap().is_empty(),
            "[{name}] 记忆向量不由写路径产生"
        );
        let missing: Vec<String> = lt
            .store
            .transcripts_without_vector(None, 50)
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(missing, live, "[{name}] 缺向量的可入索引段");

        // 旧模型缺行回填（batch=1：逐条分页走完）
        let old = old_model().await;
        lt.set_embedder(Some(embedder_for(&old.uri())));
        let rep = lt.backfill_embeddings(1).await.unwrap();
        assert_eq!(
            (
                rep.embedded,
                rep.errors,
                rep.segments_embedded,
                rep.segment_errors
            ),
            (3, 0, 3, 0),
            "[{name}] 回填补齐三条记忆与三个活段"
        );
        assert!(
            lt.store
                .transcripts_without_vector(None, 50)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 回填后无缺行"
        );
        let mut vals: Vec<Vec<f32>> = lt
            .store
            .get_all_vectors()
            .await
            .unwrap()
            .into_iter()
            .map(|(_, _, v)| v)
            .collect();
        vals.sort_by(|a, c| a.partial_cmp(c).unwrap());
        assert_eq!(vals, vec![[0.9, 0.1]; 3], "[{name}] 记忆带旧模型的向量");
        let mut hit: Vec<String> = lt
            .store
            .transcript_knn(&[0.9, 0.1], 10, "o1", None)
            .await
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        hit.sort();
        assert_eq!(hit, live, "[{name}] 活段有向量，不可信段与分块键段没有");
        let again = lt.backfill_embeddings(1).await.unwrap();
        assert_eq!(
            (again.embedded, again.segments_embedded),
            (0, 0),
            "[{name}] 再跑回填零嵌入"
        );

        // 新模型：缺行回填对已有向量的行无能为力（零调用）
        let server = MockServer::start().await;
        let calls = CountingEmbeddings(Arc::new(AtomicUsize::new(0)));
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(calls.clone())
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        let rep = lt.backfill_embeddings(1).await.unwrap();
        assert_eq!(
            (rep.embedded, rep.segments_embedded),
            (0, 0),
            "[{name}] 缺行回填不重嵌已有向量"
        );
        assert_eq!(calls.0.load(Ordering::SeqCst), 0, "[{name}]");

        // 强制重嵌（batch=2）游标续跑到尾
        let mut cursor: Option<String> = None;
        let (mut mem_total, mut seg_total, mut steps) = (0, 0, 0);
        loop {
            steps += 1;
            assert!(steps <= 20, "[{name}] 游标不前进——续跑死循环");
            let step = lt.reembed_step(2, cursor.as_deref()).await.unwrap();
            assert!(
                step.report.embedded + step.report.segments_embedded <= 2,
                "[{name}] 一步至多 batch 条：{:?}",
                step.report
            );
            assert_eq!(
                (step.report.errors, step.report.segment_errors),
                (0, 0),
                "[{name}]"
            );
            mem_total += step.report.embedded;
            seg_total += step.report.segments_embedded;
            match step.cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        assert_eq!((mem_total, seg_total), (3, 3), "[{name}] 全库不重不漏");
        assert_eq!(
            calls.0.load(Ordering::SeqCst),
            6,
            "[{name}] 每个可入索引的行恰好嵌一次"
        );
        let mut vals: Vec<Vec<f32>> = lt
            .store
            .get_all_vectors()
            .await
            .unwrap()
            .into_iter()
            .map(|(_, _, v)| v)
            .collect();
        vals.sort_by(|a, c| a.partial_cmp(c).unwrap());
        assert_eq!(
            vals,
            vec![vec![0.01, 0.5], vec![0.02, 0.5], vec![0.03, 0.5]],
            "[{name}] 记忆向量被新模型覆盖（前三次调用）"
        );
        for (i, id) in live.iter().enumerate() {
            let n = (4 + i) as f32 / 100.0;
            let top = lt
                .store
                .transcript_knn(&[n, 0.5], 1, "o1", None)
                .await
                .unwrap();
            assert_eq!(
                top[0].0,
                *id,
                "[{name}] 段向量被新模型覆盖（第 {} 次调用）",
                4 + i
            );
        }

        // 全程不留占位行：底账整批可解码，恰是采过的五行
        let rows = lt
            .store
            .unprocessed_transcripts(None, u32::MAX, true)
            .await
            .unwrap();
        let mut ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        ids.sort();
        let mut all = live.clone();
        all.extend(skipped.iter().cloned());
        all.sort();
        assert_eq!(ids, all, "[{name}] 段底账恰是采过的五行（无占位行）");
    }
}

/// 重嵌是维护性读：写入面的内联重嵌（门面 `embed_memory`）、缺行回填、强制重嵌三条
/// 路取行都走静默读——配了 embedder 的部署里，被嵌过的行 `last_accessed_at` 仍为空
/// （访问信号只来自真实的检索命中与读取）；响读一次之后才有值（对照锚）。
#[tokio::test]
async fn embed_paths_leave_last_accessed_untouched_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();

        // 没配 embedder 时落两行（写路径不产生记忆向量——缺行由回填补）
        let first = [
            lt.add(matrix_memory(0)).await.unwrap(),
            lt.add(matrix_memory(1)).await.unwrap(),
        ];
        let server = old_model().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        // 配了 embedder 之后落第三行并内联重嵌——REST save、两形态的 MCP
        // `memory_add`、REST PATCH 与 upsert-by-source、dream 各 pass 落库后走的
        // 都是这个门面入口（`lt.add` 自己不嵌记忆）
        let third = lt.add(matrix_memory(2)).await.unwrap();
        lt.embed_memory(&third.id).await.unwrap();

        // 缺行回填补前两行
        let rep = lt.backfill_embeddings(1).await.unwrap();
        assert_eq!((rep.embedded, rep.errors), (2, 0), "[{name}] 回填两行");

        // 强制重嵌全库：游标续跑到尾（至多十步——游标不前进时由条数断言兜住）
        let mut cursor: Option<String> = None;
        let mut reembedded = 0;
        for _ in 0..10 {
            let step = lt.reembed_step(10, cursor.as_deref()).await.unwrap();
            assert_eq!(
                (step.report.errors, step.report.segment_errors),
                (0, 0),
                "[{name}]"
            );
            reembedded += step.report.embedded;
            match step.cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        assert_eq!(reembedded, 3, "[{name}] 全库重嵌三行");

        assert_eq!(
            lt.store.get_all_vectors().await.unwrap().len(),
            3,
            "[{name}] 三行都有向量"
        );
        for (ctx, id) in [
            ("内联重嵌", third.id.as_str()),
            ("回填", first[0].id.as_str()),
            ("回填", first[1].id.as_str()),
        ] {
            assert_eq!(
                lt.store
                    .get_memory_quiet(id)
                    .await
                    .unwrap()
                    .unwrap()
                    .last_accessed_at,
                None,
                "[{name}] {ctx}过的行不触 last_accessed_at"
            );
        }

        // 对照锚：响读一次之后才有值
        lt.get(&third.id).await.unwrap().expect("行在场");
        assert!(
            lt.store
                .get_memory_quiet(&third.id)
                .await
                .unwrap()
                .unwrap()
                .last_accessed_at
                .is_some(),
            "[{name}] 响读触 recency（对照锚）"
        );
    }
}

/// 毒行按轮退避（记忆两个循环——缺行与掉队——同账同键）：一行嵌入恒失败（端点
/// 对它的嵌入文本恒回 500）时，第一回计入 `errors` 并记账；紧接着那一回不再打
/// 端点、计入 `backoff`；再下一回重试一次仍失败；之后三回都跳过（端点请求数
/// 不变）；端点改回 200 之后的那一回重试成功、账清掉，再下一回 `backoff == 0`。
/// 好行不受牵连（矩阵）。
#[tokio::test]
async fn poison_rows_back_off_per_round_across_backends() {
    let h = harness().await;
    let emb = RoutedEmbeddings::default();
    let server = mount_routed(&emb).await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();
        emb.reset();
        // 缺行：好、毒、好
        for i in 0..3 {
            lt.add(matrix_memory(i)).await.unwrap();
        }
        let missing_poison = matrix_embed_text(1);
        // 掉队行：带哈希的向量，之后在存储层直改内容（不经重嵌）→ 掉队；新内容也毒
        let stale = lt.add(matrix_memory(7)).await.unwrap().id;
        assert!(
            lt.store
                .upsert_vector_if_content(
                    &stale,
                    2,
                    &[0.9, 0.1],
                    Some("矩阵记忆7"),
                    "矩阵正文编号 7，各不相同",
                )
                .await
                .unwrap(),
            "[{name}] 夹具前提：掉队行先有带哈希的向量"
        );
        lt.store
            .update_memory(&stale, &matrix_memory(8), "human:hjx", "edit")
            .await
            .unwrap();
        let stale_poison = matrix_embed_text(8);
        assert_eq!(
            lt.store.stale_vector_ids(10).await.unwrap(),
            vec![stale.clone()],
            "[{name}] 夹具前提：该行掉队"
        );
        emb.set_poison(&missing_poison, true);
        emb.set_poison(&stale_poison, true);
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 第一回：两行毒行各计一次 errors，好行照常嵌入
        let r1 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r1.embedded, r1.errors, r1.backoff, r1.stale),
            (2, 2, 0, 1),
            "[{name}] 第一回：好行嵌入、毒行计 errors（实得 {:?}）",
            r1
        );
        let hits = emb.texts().len();
        assert_eq!(hits, 4, "[{name}] 两行好行 + 两行毒行各打一次端点");

        // 第二回：毒行不再打端点，计入 backoff
        let r2 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r2.backoff, r2.errors),
            (2, 0),
            "[{name}] 第二回：毒行跳轮、不失败（实得 {:?}）",
            r2
        );
        assert_eq!(emb.texts().len(), hits, "[{name}] 第二回没有打端点");

        // 第三回：重试一次，仍失败
        let r3 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r3.backoff, r3.errors),
            (0, 2),
            "[{name}] 第三回重试（实得 {:?}）",
            r3
        );
        assert_eq!(emb.texts().len(), hits + 2, "[{name}] 第三回两行各重试一次");

        // 之后三回都跳过
        for round in 4..=6 {
            let r = lt.backfill_embeddings(10).await.unwrap();
            assert_eq!(
                (r.backoff, r.errors),
                (2, 0),
                "[{name}] 第 {round} 回跳轮（实得 {:?}）",
                r
            );
        }
        assert_eq!(emb.texts().len(), hits + 2, "[{name}] 三回都没打端点");

        // 端点改回 200：下一回重试成功、账清掉
        emb.set_poison(&missing_poison, false);
        emb.set_poison(&stale_poison, false);
        let r7 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r7.embedded, r7.errors, r7.backoff),
            (2, 0, 0),
            "[{name}] 治好之后的那一回重试成功（实得 {:?}）",
            r7
        );
        assert_eq!(emb.texts().len(), hits + 4, "[{name}] 两行各重试一次即成功");
        assert!(
            lt.store.stale_vector_ids(10).await.unwrap().is_empty(),
            "[{name}] 掉队行已重算"
        );

        // 再下一回：没有缺行 / 掉队行，backoff 为 0，不打端点
        let r8 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(r8, BackfillReport::default(), "[{name}] 账已清、无缺行");
        assert_eq!(emb.texts().len(), hits + 4, "[{name}] 没打端点");
    }
}

/// 会话段那一支同样按轮退避（键是段 id）：一条活段的正文被端点恒拒——第一回
/// `segment_errors == 1`、好段照常嵌入；第二回不打端点、`backoff == 1`；第三回
/// 重试仍失败；之后三回跳过；端点改回 200 之后的那一回补上、账清掉（矩阵）。
#[tokio::test]
async fn poison_segments_back_off_per_round_across_backends() {
    let h = harness().await;
    let emb = RoutedEmbeddings::default();
    let server = mount_routed(&emb).await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();
        emb.reset();
        // 没配 embedder 时采两条活段（缺向量），再挂 embedder 跑回填
        let seg = |session_id: &str, content: &str| NewTranscript {
            owner: "o1".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        };
        lt.capture_transcript(&seg("seg-good", "好段正文：端点照常应答"))
            .await
            .unwrap();
        let poison_id = lt
            .capture_transcript(&seg("seg-poison", "毒段正文：端点恒拒"))
            .await
            .unwrap()
            .record
            .id;
        emb.set_poison("毒段正文：端点恒拒", true);
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let r1 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r1.segments_embedded, r1.segment_errors, r1.backoff),
            (1, 1, 0),
            "[{name}] 第一回：好段嵌入、毒段计 segment_errors（实得 {:?}）",
            r1
        );
        let hits = emb.texts().len();
        assert_eq!(hits, 2, "[{name}] 两条段各打一次端点");

        let r2 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r2.backoff, r2.segment_errors),
            (1, 0),
            "[{name}] 第二回：毒段跳轮（实得 {:?}）",
            r2
        );
        assert_eq!(emb.texts().len(), hits, "[{name}] 第二回没有打端点");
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
            vec![poison_id.clone()],
            "[{name}] 毒段仍缺向量（跳轮不是放弃）"
        );

        let r3 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r3.backoff, r3.segment_errors),
            (0, 1),
            "[{name}] 第三回重试仍失败（实得 {:?}）",
            r3
        );
        assert_eq!(emb.texts().len(), hits + 1, "[{name}] 第三回重试了一次");
        for round in 4..=6 {
            let r = lt.backfill_embeddings(10).await.unwrap();
            assert_eq!(
                (r.backoff, r.segment_errors),
                (1, 0),
                "[{name}] 第 {round} 回跳轮（实得 {:?}）",
                r
            );
        }
        assert_eq!(emb.texts().len(), hits + 1, "[{name}] 三回都没打端点");

        emb.set_poison("毒段正文：端点恒拒", false);
        let r7 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r7.segments_embedded, r7.segment_errors, r7.backoff),
            (1, 0, 0),
            "[{name}] 治好之后的那一回补上（实得 {:?}）",
            r7
        );
        assert!(
            lt.store
                .transcripts_without_vector(None, 50)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 不再有缺向量的段"
        );
        let r8 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(r8, BackfillReport::default(), "[{name}] 账已清、无缺段");
        assert_eq!(emb.texts().len(), hits + 2, "[{name}] 没打端点");
    }
}

/// 回填进程内单飞：第一条 `backfill_embeddings` 卡在端点上时，第二条立即答
/// `busy`（计数全 0），扣住期间的 `reembed_step` 同样答 busy 且游标原样回传
/// （请求 `None` 回 `None`）；放行后第一条照常完成，端点收到的嵌入请求里那一行
/// 只有一份；锁随函数体释放，之后不再 busy（矩阵）。
#[tokio::test]
async fn backfill_is_single_flight_across_backends() {
    let h = harness().await;
    let emb = RoutedEmbeddings::default();
    let server = mount_routed(&emb).await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();
        emb.reset();
        lt.add(matrix_memory(0)).await.unwrap();
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 第一条回填列出该行，嵌入请求被端点扣住
        emb.hold_for(HOLD);
        let run = lt.backfill_embeddings(10);
        tokio::pin!(run);
        wait_until_held(&emb, &mut run, name).await;
        emb.hold_for(Duration::ZERO);

        // 第二条立即答 busy
        let second = tokio::time::timeout(HOLD, lt.backfill_embeddings(10))
            .await
            .unwrap_or_else(|_| panic!("[{name}] 第二条回填没有立即返回"));
        assert_eq!(
            second.unwrap(),
            BackfillReport {
                busy: true,
                ..Default::default()
            },
            "[{name}] 另一次回填在飞：busy 且计数全 0"
        );
        // 扣住期间的强制重嵌一步：busy、游标原样回传（None 回 None）
        let step = tokio::time::timeout(HOLD, lt.reembed_step(10, Some("m:01AAA")))
            .await
            .unwrap_or_else(|_| panic!("[{name}] reembed_step 没有立即返回"))
            .unwrap();
        assert!(
            step.report.busy,
            "[{name}] reembed_step 同样 busy（实得 {:?}）",
            step
        );
        assert_eq!(
            step.cursor.as_deref(),
            Some("m:01AAA"),
            "[{name}] 游标原样回传"
        );
        let step0 = tokio::time::timeout(HOLD, lt.reembed_step(10, None))
            .await
            .unwrap_or_else(|_| panic!("[{name}] reembed_step 没有立即返回"))
            .unwrap();
        assert!(step0.report.busy, "[{name}]");
        assert_eq!(step0.cursor, None, "[{name}] 请求 None 回 None");

        // 放行：第一条照常完成
        let first = tokio::time::timeout(HOLD * 2, &mut run)
            .await
            .unwrap_or_else(|_| panic!("[{name}] 回填没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            (first.embedded, first.busy),
            (1, false),
            "[{name}] 第一条照常完成（实得 {:?}）",
            first
        );
        assert_eq!(emb.texts().len(), 1, "[{name}] 那一行只有一份嵌入请求");

        // 锁已随函数体释放
        let after = lt.backfill_embeddings(10).await.unwrap();
        assert!(!after.busy, "[{name}] 放行之后不再 busy");
        let step = lt.reembed_step(10, None).await.unwrap();
        assert!(!step.report.busy, "[{name}]");
    }
}

/// 扣住的 `reembed_step` 在飞时 `backfill_embeddings` 同样答 busy——两条路共用
/// 一把锁；放行后那一步照常完成（矩阵）。
#[tokio::test]
async fn a_held_reembed_step_makes_backfill_answer_busy_across_backends() {
    let h = harness().await;
    let emb = RoutedEmbeddings::default();
    let server = mount_routed(&emb).await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();
        emb.reset();
        lt.add(matrix_memory(0)).await.unwrap();
        lt.set_embedder(Some(embedder_for(&server.uri())));

        emb.hold_for(HOLD);
        let run = lt.reembed_step(10, None);
        tokio::pin!(run);
        wait_until_held(&emb, &mut run, name).await;
        emb.hold_for(Duration::ZERO);

        let bf = tokio::time::timeout(HOLD, lt.backfill_embeddings(10))
            .await
            .unwrap_or_else(|_| panic!("[{name}] backfill_embeddings 没有立即返回"))
            .unwrap();
        assert_eq!(
            bf,
            BackfillReport {
                busy: true,
                ..Default::default()
            },
            "[{name}] 强制重嵌在飞：回填答 busy 且计数全 0"
        );
        let again = tokio::time::timeout(HOLD, lt.reembed_step(10, Some("t:01BBB")))
            .await
            .unwrap_or_else(|_| panic!("[{name}] 第二个 reembed_step 没有立即返回"))
            .unwrap();
        assert!(again.report.busy, "[{name}]");
        assert_eq!(
            again.cursor.as_deref(),
            Some("t:01BBB"),
            "[{name}] 游标原样回传"
        );

        let step = tokio::time::timeout(HOLD * 2, &mut run)
            .await
            .unwrap_or_else(|_| panic!("[{name}] reembed_step 没能在扣住窗口内做完"))
            .unwrap();
        assert_eq!(
            (step.report.embedded, step.report.busy),
            (1, false),
            "[{name}] 扣住的那一步照常完成（实得 {:?}）",
            step
        );
        assert!(
            step.cursor.as_deref().is_some_and(|c| c.starts_with("m:")),
            "[{name}] 记忆页非空 → 游标落在记忆相位"
        );
        assert_eq!(emb.texts().len(), 1, "[{name}] 那一行只有一份嵌入请求");
    }
}

/// 端点宕机不进退避：桩对所有行答 500 连续三回（每回 `errors == N`——端点类失败每轮
/// 照旧重试、每轮一条 warn），端点恢复后的紧接着那一回全部补上、`backoff == 0`、
/// 端点请求数正好 N。退避只给「内容被端点拒」（4xx 里与内容有关的那几类）的毒行；
/// 宕机 / 超时 / 5xx / 限流 / 鉴权这类不挑内容的失败照改动前的行为（矩阵）。
#[tokio::test]
async fn an_outage_does_not_put_rows_into_backoff_across_backends() {
    let h = harness().await;
    let emb = RoutedEmbeddings::default();
    let server = mount_routed(&emb).await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();
        emb.reset();
        for i in 0..3 {
            lt.add(matrix_memory(i)).await.unwrap();
        }
        lt.set_embedder(Some(embedder_for(&server.uri())));

        emb.set_outage(true);
        for round in 1..=3 {
            let r = lt.backfill_embeddings(10).await.unwrap();
            assert_eq!(
                (r.errors, r.embedded, r.backoff),
                (3, 0, 0),
                "[{name}] 第 {round} 回：端点类失败计 errors、不退避（实得 {:?}）",
                r
            );
        }
        assert_eq!(emb.texts().len(), 9, "[{name}] 三回各打 N 次——每轮照旧重试");
        assert!(
            lt.store.get_all_vectors().await.unwrap().is_empty(),
            "[{name}] 宕机期间一行都没补上"
        );

        emb.set_outage(false);
        let after = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (after.embedded, after.errors, after.backoff),
            (3, 0, 0),
            "[{name}] 恢复后紧接着的那一回全部补上（实得 {:?}）",
            after
        );
        assert_eq!(emb.texts().len(), 12, "[{name}] 恢复的那一回正好打了 N 次");
        assert_eq!(
            lt.store.get_all_vectors().await.unwrap().len(),
            3,
            "[{name}] 全部补上"
        );
    }
}

/// 换模型清账：毒行失败两回（跳 3 轮）、正坐在退避里时 `set_embedder` 换一份配置——
/// 旧模型 / 旧端点对这一行下的「毒」结论对新配置不作数，下一回立即重试；不换配置
/// 的话这一回本该还在跳（对照锚）。这里换的是另一个不毒的桩（矩阵）。
#[tokio::test]
async fn swapping_the_embedder_clears_the_backoff_account_across_backends() {
    let h = harness().await;
    let emb = RoutedEmbeddings::default();
    let server = mount_routed(&emb).await;
    let emb2 = RoutedEmbeddings::default();
    let server2 = mount_routed(&emb2).await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();
        emb.reset();
        emb2.reset();
        lt.add(matrix_memory(1)).await.unwrap();
        let poison_text = matrix_embed_text(1);
        emb.set_poison(&poison_text, true);
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 失败 → 跳 1 轮 → 失败 → 跳 3 轮：此刻还剩 2 轮要跳
        let r1 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r1.errors, r1.backoff),
            (1, 0),
            "[{name}] 第一回：毒行计 errors（实得 {:?}）",
            r1
        );
        let r2 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r2.embedded, r2.backoff),
            (0, 1),
            "[{name}] 第二回：跳 1 轮（实得 {:?}）",
            r2
        );
        let r3 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r3.errors, r3.backoff),
            (1, 0),
            "[{name}] 第三回：重试、再失败（实得 {:?}）",
            r3
        );
        let r4 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r4.embedded, r4.backoff),
            (0, 1),
            "[{name}] 第四回：跳 3 轮中的第一轮（实得 {:?}）",
            r4
        );

        lt.set_embedder(Some(embedder_for(&server2.uri())));
        let r5 = lt.backfill_embeddings(10).await.unwrap();
        assert_eq!(
            (r5.embedded, r5.errors, r5.backoff),
            (1, 0, 0),
            "[{name}] 换了模型：下一回立即重试（实得 {:?}）",
            r5
        );
        assert_eq!(
            emb2.texts(),
            vec![poison_text],
            "[{name}] 新端点恰收到这一行"
        );
        assert_eq!(emb.texts().len(), 2, "[{name}] 旧端点只收到失败的那两次");
    }
}
