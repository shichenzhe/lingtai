//! 缺行回填与强制重嵌的编排面：双后端等价矩阵（SQLite / PG 同一断言集）。
//! 回填与重嵌的编排代码本身不分后端，分后端的只有它调用的存储契约
//! （`transcripts_without_vector` / `memory_ids_after` / 向量写入——契约面在
//! lingtai-store 的 dual_tests 逐条双后端验过）；这里验的是整条链在两后端
//! 上读数一致。逐行断言都带后端名，红了直接看得出是哪一臂。

use lingtai_llm::EmbedCfg;
use lingtai_memory::Lingtai;
use lingtai_search::vector::Embedder;
use lingtai_store::test_support::harness;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
