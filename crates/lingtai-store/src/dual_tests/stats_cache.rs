//! stats 与 gen_cache/dream_state 双后端等价用例。

use std::sync::Arc;

use super::harness::*;
use lingtai_types::model::{MemoryStatus, MemoryType};

/// `stats_counts` 单查询聚合双后端等价——空库全零；混合数据
/// （四型四态记忆 / 会话去重后的 transcripts / 向量行）下结构与分布
/// 逐字段一致（分布只含在场取值、key 升序——同一断言集跑两后端即
/// 等价证明）。
#[tokio::test]
async fn stats_counts_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 空库：全零、分布空
        assert_eq!(
            b.stats_counts().await.unwrap(),
            crate::backend::StatsCounts::default(),
            "[{name}] 空库应全零"
        );

        // 混合数据：四型各一，状态流转出 pending/active/conflict/archived
        let m1 = b
            .add_memory(&nm("统计甲（pending episodic）"))
            .await
            .unwrap();
        let mut sem = nm("统计乙：semantic 正文超过十个字符");
        sem.type_ = MemoryType::Semantic;
        sem.status = MemoryStatus::Active;
        let m2 = b.add_memory(&sem).await.unwrap();
        let mut proc = nm("统计丙：procedural 正文超过十个字符");
        proc.type_ = MemoryType::Procedural;
        proc.status = MemoryStatus::Active;
        let m3 = b.add_memory(&proc).await.unwrap();
        b.set_status(&m3.id, MemoryStatus::Conflict, "dream", "audit: 统计")
            .await
            .unwrap();
        let mut fb = nm("统计丁（feedback）");
        fb.type_ = MemoryType::Feedback;
        fb.status = MemoryStatus::Active;
        let m4 = b.add_memory(&fb).await.unwrap();
        b.set_status(&m4.id, MemoryStatus::Archived, "human:t", "ui: 归档")
            .await
            .unwrap();

        // transcripts：两个 session 各一行（同 session 重传 upsert 去重）
        b.upsert_transcript_tristate_timed(&nt("st-1", "第一次全量"), None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt("st-2", "另一会话"), None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt("st-1", "第二次全量"), None)
            .await
            .unwrap();

        // 向量行 ×2（harness dims=2）
        b.upsert_vector(&m1.id, 2, &[0.1, 0.2]).await.unwrap();
        b.upsert_vector(&m2.id, 2, &[0.3, 0.4]).await.unwrap();

        assert_eq!(
            b.stats_counts().await.unwrap(),
            crate::backend::StatsCounts {
                memories_total: 4,
                memories_by_type: vec![
                    ("episodic".into(), 1),
                    ("feedback".into(), 1),
                    ("procedural".into(), 1),
                    ("semantic".into(), 1),
                ],
                memories_by_status: vec![
                    ("active".into(), 1),
                    ("archived".into(), 1),
                    ("conflict".into(), 1),
                    ("pending".into(), 1),
                ],
                transcripts: 2,
                vectors: 2,
            },
            "[{name}] 计数与分布（key 升序、只含在场取值）"
        );
    }
}

#[tokio::test]
async fn dream_state_roundtrip() {
    let h = harness().await;
    for (name, b) in &h.cases {
        assert_eq!(
            b.get_dream_state("encode_watermark").await.unwrap(),
            None,
            "[{name}]"
        );
        b.set_dream_state("encode_watermark", "01jdz0aaaaaaaaaaaaaaaaaaaaaa")
            .await
            .unwrap();
        b.set_dream_state("encode_watermark", "01jdz0bbbbbbbbbbbbbbbbbbbbbb")
            .await
            .unwrap();
        assert_eq!(
            b.get_dream_state("encode_watermark")
                .await
                .unwrap()
                .as_deref(),
            Some("01jdz0bbbbbbbbbbbbbbbbbbbbbb"),
            "[{name}] UPSERT 覆盖语义"
        );
        assert_eq!(
            b.get_dream_state("other_key").await.unwrap(),
            None,
            "[{name}]"
        );
    }
}

/// `list_dream_state_prefix` 双后端等价：前缀命中 + key ASC
/// 确定性序 + 前缀外不收；键含 `%`/`_`（合法文件名字符）不误配——
/// substr/left 定长截取等值（按字符计数，两后端同口径），非 LIKE
/// 通配域。
#[tokio::test]
async fn dream_state_prefix_listing_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.set_dream_state("ingest:docs:/r/b%25.md", "1:2;[]")
            .await
            .unwrap();
        b.set_dream_state("ingest:docs:/r/a.md", "3:4;[]")
            .await
            .unwrap();
        b.set_dream_state("ingest:claude-code:/r/a.jsonl", "5:6")
            .await
            .unwrap();
        let kvs = b.list_dream_state_prefix("ingest:docs:").await.unwrap();
        assert_eq!(
            kvs,
            vec![
                ("ingest:docs:/r/a.md".to_string(), "3:4;[]".to_string()),
                ("ingest:docs:/r/b%25.md".to_string(), "1:2;[]".to_string()),
            ],
            "[{name}] 前缀命中 + key ASC；% 键不吞前缀域、前缀外不收"
        );
        assert!(
            b.list_dream_state_prefix("ingest:none:")
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 无命中 = 空"
        );
        for (k, _) in &kvs {
            b.delete_dream_state(k).await.unwrap();
        }
        b.delete_dream_state("ingest:claude-code:/r/a.jsonl")
            .await
            .unwrap();
    }
}

/// gen_cache DAO 双后端等价：缺行 None → set → get 整行 → 同 key
/// UPSERT 覆盖 → updated_at RFC3339 可解析。
#[tokio::test]
async fn gen_cache_roundtrip_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        assert!(
            b.get_gen_cache("l0:s=8:l=15").await.unwrap().is_none(),
            "[{name}] 缺行应 None"
        );
        b.set_gen_cache("l0:s=8:l=15", r#"{"summary":"摘要"}"#, "fp-1")
            .await
            .unwrap();
        let row = b.get_gen_cache("l0:s=8:l=15").await.unwrap().unwrap();
        assert_eq!(
            row.payload, r#"{"summary":"摘要"}"#,
            "[{name}] payload 原样"
        );
        assert_eq!(row.fingerprint, "fp-1", "[{name}] fingerprint");
        chrono::DateTime::parse_from_rfc3339(&row.updated_at)
            .unwrap_or_else(|e| panic!("[{name}] updated_at 应 RFC3339：{e}"));
        // 同 key UPSERT 覆盖（整行）
        b.set_gen_cache("l0:s=8:l=15", r#"{"summary":"新摘要"}"#, "fp-2")
            .await
            .unwrap();
        let row = b.get_gen_cache("l0:s=8:l=15").await.unwrap().unwrap();
        assert_eq!(
            row.payload, r#"{"summary":"新摘要"}"#,
            "[{name}] 覆盖 payload"
        );
        assert_eq!(row.fingerprint, "fp-2", "[{name}] 覆盖 fingerprint");
        // 其它 key 互不干扰
        assert!(
            b.get_gen_cache("l0:s=8:l=30").await.unwrap().is_none(),
            "[{name}] key 精确匹配"
        );
    }
}

// ---- 行级可见列表（SQL 谓词，双后端等价） ----

/// `take_dream_state`（取走即删，单语句原子）双后端等价：缺键 → None
/// 且不报错；在场 → 返回值且行已删；再取 → None；8 路并发取同一键恰有
/// 一个拿到值（rotate-on-use 的原子性靠它——读与删之间的窗口不存在）。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn take_dream_state_atomic_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        assert!(
            b.take_dream_state("take:none").await.unwrap().is_none(),
            "[{name}] 缺键应 None"
        );
        b.set_dream_state("take:k", "v1").await.unwrap();
        assert_eq!(
            b.take_dream_state("take:k").await.unwrap().as_deref(),
            Some("v1"),
            "[{name}] 取走应返回值"
        );
        assert!(
            b.get_dream_state("take:k").await.unwrap().is_none(),
            "[{name}] 取走后行已删"
        );
        assert!(
            b.take_dream_state("take:k").await.unwrap().is_none(),
            "[{name}] 再取应 None"
        );

        b.set_dream_state("take:race", "v2").await.unwrap();
        let mut handles = Vec::new();
        for _ in 0..8 {
            let b = Arc::clone(b);
            handles.push(tokio::spawn(async move {
                b.take_dream_state("take:race").await.unwrap()
            }));
        }
        let mut got = 0;
        for handle in handles {
            if handle.await.unwrap().is_some() {
                got += 1;
            }
        }
        assert_eq!(got, 1, "[{name}] 并发取同一键恰有一个拿到值");
    }
}
