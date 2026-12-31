//! 检索域双后端等价用例（KNN/向量/BM25/pg_search 矩阵）。

use super::harness::*;
use crate::backend::StoreBackend;
use crate::backend::{KnnFilter, MemFilter};
use crate::pg::{Bm25Backend, PG_GUARD, PgStore, extversion_at_least};
use crate::sqlite::SqliteStore;
use lingtai_types::model::{CoreError, Memory, MemoryStatus, MemoryType, NewMemory, NewTranscript};
use sqlx::{PgPool, Row};

/// 默认可见集仅 active（R-B15-1）双后端等价：pending 行带向量且更近，
/// 默认 KNN 仍不可见；显式 statuses=[Pending] 管理面可查。
#[tokio::test]
async fn default_visible_set_excludes_pending_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut a = nm("默认可见 active 条目：灵台记忆正文");
        a.status = MemoryStatus::Active;
        let a = b.add_memory(&a).await.unwrap();
        b.upsert_vector(&a.id, 2, &[0.9, 0.2]).await.unwrap();

        let mut p = nm("待审 pending 条目：待审记忆正文");
        p.status = MemoryStatus::Pending;
        let p = b.add_memory(&p).await.unwrap();
        // pending 向量与查询更近——默认集仍须排除
        b.upsert_vector(&p.id, 2, &[0.95, 0.1]).await.unwrap();

        let hits = b
            .knn(&[0.95f32, 0.1], 5, &KnnFilter::visible())
            .await
            .unwrap();
        assert!(
            hits.iter().all(|(id, _)| *id != p.id),
            "[{name}] pending 退出默认 KNN 可见集"
        );
        assert!(
            hits.iter().any(|(id, _)| *id == a.id),
            "[{name}] active 仍在默认可见集"
        );

        let f = KnnFilter {
            statuses: vec![MemoryStatus::Pending],
            ..KnnFilter::visible()
        };
        let hits = b.knn(&[0.95f32, 0.1], 5, &f).await.unwrap();
        assert!(
            hits.iter().any(|(id, _)| *id == p.id),
            "[{name}] 显式 pending 可查（管理面）"
        );
    }
}

/// knn 时间过滤（双后端）：近邻填充早于 since、合格项晚于 since 且
/// 向量更远——k=1 扩窗召回合格项（PG SQL 下推 BETWEEN 形 / sqlite
/// 逐候选判定同语义）；until 早于一切 → 空；无区间零漂移。
#[tokio::test]
async fn time_range_knn_filters_across_backends() {
    use crate::backend::{KnnFilter, TimeRange};
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut earliest = String::new();
        for i in 0..2 {
            let mut m = nm(&format!("knn 时间填充正文{i}"));
            m.status = MemoryStatus::Active;
            let mem = b.add_memory(&m).await.unwrap();
            if i == 0 {
                earliest = mem.created_at.clone();
            }
            b.upsert_vector(&mem.id, 2, &[0.9, 0.2]).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        let mut qual = nm("knn 时间合格正文：深夜运维");
        qual.status = MemoryStatus::Active;
        let qualified = b.add_memory(&qual).await.unwrap();
        b.upsert_vector(&qualified.id, 2, &[0.1, 0.99])
            .await
            .unwrap();

        let f = KnnFilter::visible();
        // since = 合格项 created_at：填充（更早）被剔，k=1 召回合格项
        let r = TimeRange::parse_opt(Some(qualified.created_at.as_str()), None)
            .unwrap()
            .unwrap();
        let hits = b.knn_ranged(&[0.9f32, 0.2], 1, &f, Some(&r)).await.unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![qualified.id.as_str()],
            "[{name}] 时间谓词剔填充、召回界内合格项"
        );

        // until = 最早行前 1 秒 → 空
        let before_all = (chrono::DateTime::parse_from_rfc3339(&earliest).unwrap()
            - chrono::TimeDelta::seconds(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let r = TimeRange::parse_opt(None, Some(before_all.as_str()))
            .unwrap()
            .unwrap();
        let hits = b.knn_ranged(&[0.9f32, 0.2], 3, &f, Some(&r)).await.unwrap();
        assert!(hits.is_empty(), "[{name}] 全行界外应空：{hits:?}");

        // 无区间零漂移：填充占前二，合格项不入 top-2
        let hits = b.knn(&[0.9f32, 0.2], 2, &f).await.unwrap();
        assert_eq!(hits.len(), 2, "[{name}]");
        assert!(
            !hits.iter().any(|(id, _)| *id == qualified.id),
            "[{name}] 无区间保持原语义"
        );
    }
}

/// transcripts 段向量三方法双后端等价——upsert 落段向量、
/// KNN 余弦最近者居首（占位段行无 owner 元数据时任何 owner 可检，
/// 见 [`StoreBackend::transcript_knn`] 的占位行语义）、delete 后无
/// 命中。向量行以段 id 为主键整行覆盖（同 mem_vec 口径）。
#[tokio::test]
async fn transcript_knn_roundtrip_across_backends() {
    let h = harness().await;
    for (name, store) in h.cases {
        store
            .transcript_upsert_vec("seg-a", &[0.1, 0.9])
            .await
            .unwrap();
        store
            .transcript_upsert_vec("seg-b", &[0.9, 0.1])
            .await
            .unwrap();
        let hits = store
            .transcript_knn(&[0.15, 0.85], 2, "o1", None)
            .await
            .unwrap();
        assert!(hits.len() >= 2, "{name}");
        assert_eq!(hits[0].0, "seg-a", "{name}: 余弦最近者应居首");
        store
            .transcript_delete_vec(&["seg-a", "seg-b"])
            .await
            .unwrap();
        let after = store
            .transcript_knn(&[0.15, 0.85], 2, "o1", None)
            .await
            .unwrap();
        assert!(after.is_empty(), "{name}: 删除后应无命中");
    }
}

/// 段内置 BM25 通道——sqlite / PG tantivy 逃生舱恒 `None`
/// （回落门面 [`crate::index::TranscriptIndexer`]）；pg_search 主路径
/// `Some` 且行为闭合：守卫（untrusted 行、docs 键域 `-p`
/// 分量行不命中）+ owner 过滤 + 查询预分词（多词 OR 命中）。
#[tokio::test]
async fn transcript_bm25_native_equivalent_across_backends() {
    let h = harness().await;
    for (name, store) in h.cases {
        // sqlite 臂走门面 tantivy（本用例只测 PG 内置通道存在性 + 行为）
        if let Some(r) = store.transcript_bm25_native("部署", "o1", 5).await {
            let hits = r.unwrap();
            assert!(hits.iter().all(|(id, _)| !id.is_empty()), "{name}");
        }
    }
    // pg_search 主路径（harness 窗口内 unguarded 副本，见形态注记）
    if let Some(pgs) = pgsearch_under_guard().await {
        let good = pgs
            .upsert_transcript_tristate_timed(
                &nt_owner("o1", "s-w001", "部署采用了蓝绿发布策略"),
                None,
            )
            .await
            .unwrap()
            .record;
        let docs = pgs
            .upsert_transcript_tristate_timed(
                &nt_owner("o1", "docs-readme-p001-w001", "部署文档的备份段落"),
                None,
            )
            .await
            .unwrap()
            .record;
        let untrusted_rec = pgs
            .upsert_transcript_tristate_timed(
                &NewTranscript {
                    untrusted: true,
                    ..nt_owner("o1", "s-w002", "不可信的部署笔记")
                },
                None,
            )
            .await
            .unwrap()
            .record;
        let other = pgs
            .upsert_transcript_tristate_timed(&nt_owner("o2", "s-w003", "他人机器的部署会话"), None)
            .await
            .unwrap()
            .record;
        let _quiet = pgs
            .upsert_transcript_tristate_timed(&nt_owner("o1", "s-w004", "无关正文不命中"), None)
            .await
            .unwrap()
            .record;
        let r = pgs.transcript_bm25_native("部署", "o1", 5).await;
        let hits = r.expect("pg_search 模式段内置 BM25 返回 Some").unwrap();
        let ids: Vec<&str> = hits.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec![good.id.as_str()],
            "守卫三排除 + owner 过滤后恰命中可信本人段"
        );
        assert!(!ids.contains(&docs.id.as_str()), "docs 键域排除");
        assert!(!ids.contains(&untrusted_rec.id.as_str()), "untrusted 排除");
        assert!(!ids.contains(&other.id.as_str()), "owner 过滤排除他人段");
        // 守卫精确化：键名里「横线后接 p」但不是三位数字块序的普通
        // 会话键，不得被 `%-p%` 粗匹配误排除
        let dashed = pgs
            .upsert_transcript_tristate_timed(
                &nt_owner(
                    "o1",
                    "guide-my-plugin-w001",
                    "dashkw 会话键名含横线 p 的普通段",
                ),
                None,
            )
            .await
            .unwrap()
            .record;
        let r = pgs.transcript_bm25_native("dashkw", "o1", 5).await;
        let hits = r.unwrap().unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![dashed.id.as_str()],
            "-p + 非三位数字的键名不在 docs 键域，照常可检"
        );
        // 多词 OR：预分词数组任一词命中（蓝绿 / 发布 各自可检）
        let r = pgs.transcript_bm25_native("蓝绿 发布", "o1", 5).await;
        let hits = r.unwrap().unwrap();
        assert_eq!(hits.len(), 1, "多词 OR 命中同一段");
        // 空查询 → Some(空)（0 命中短路，与 memories 通道同口径）
        let r = pgs.transcript_bm25_native("  ", "o1", 5).await;
        assert!(r.unwrap().unwrap().is_empty(), "空查询 0 命中");
    } else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pg_search 段通道断言跳过");
    }
}

#[tokio::test]
async fn vectors_roundtrip_upsert_and_missing_scan() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m1 = b.add_memory(&nm("连接池记忆正文")).await.unwrap();
        let m2 = b.add_memory(&nm("构建工具记忆正文")).await.unwrap();
        let m3 = b.add_memory(&nm("无向量记忆正文")).await.unwrap();

        // 初始：全部缺向量（按 id 升序）
        let missing = b.memories_without_vector(10).await.unwrap();
        assert_eq!(missing.len(), 3, "[{name}]");
        let mut sorted = missing.clone();
        sorted.sort();
        assert_eq!(missing, sorted, "[{name}] 缺向量扫描按 id 升序");

        b.upsert_vector(&m1.id, 2, &[0.99, 0.1]).await.unwrap();
        b.upsert_vector(&m2.id, 2, &[0.1, 0.99]).await.unwrap();

        let all = b.get_all_vectors().await.unwrap();
        assert_eq!(all.len(), 2, "[{name}]");
        for (id, dim, v) in &all {
            assert_eq!(*dim, 2, "[{name}]");
            if id == &m1.id {
                assert_eq!(v, &vec![0.99, 0.1], "[{name}]");
            } else {
                assert_eq!(id, &m2.id, "[{name}]");
                assert_eq!(v, &vec![0.1, 0.99], "[{name}]");
            }
        }

        // upsert 覆盖（同 memory_id 整行覆盖）：同维度换值
        b.upsert_vector(&m1.id, 2, &[0.0, 0.5]).await.unwrap();
        let all = b.get_all_vectors().await.unwrap();
        assert_eq!(all.len(), 2, "[{name}] 覆盖不得新增行");
        let (_, dim, v) = all.iter().find(|(id, ..)| id == &m1.id).unwrap();
        assert_eq!(*dim, 2, "[{name}]");
        assert_eq!(v, &vec![0.0, 0.5], "[{name}]");

        // dim 与 vec 长度不符 → 拒绝（防写坏行）
        assert!(
            b.upsert_vector(&m3.id, 2, &[0.1]).await.is_err(),
            "[{name}] dim != vec.len 应拒绝"
        );

        // 缺向量扫描只剩 m3；limit=0 → 空
        assert_eq!(
            b.memories_without_vector(10).await.unwrap(),
            vec![m3.id.clone()],
            "[{name}]"
        );
        assert!(
            b.memories_without_vector(0).await.unwrap().is_empty(),
            "[{name}]"
        );
    }
}

/// 段向量缺行扫描（回填入口）：只返回「可入索引 + 活行 + 无向量」的段并
/// 按 id 升序——不可信段、PDF 分块键段、墓碑段即使缺向量也不返回（回填
/// 写的是向量，写进去等于进向量召回）；返回完整行（回填要嵌入 content）；
/// limit 生效；补上向量后退出缺行集。
#[tokio::test]
async fn transcripts_without_vector_returns_indexable_live_rows_only() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let untrusted = NewTranscript {
            untrusted: true,
            ..nt("s-untrusted", "不可信段正文")
        };
        let live = b
            .upsert_transcript_tristate_timed(&nt("s-live", "活段正文"), None)
            .await
            .unwrap()
            .record;
        b.upsert_transcript_tristate_timed(&untrusted, None)
            .await
            .unwrap();
        b.upsert_transcript_tristate_timed(&nt("doc-a-p001-w001", "PDF 分块键段正文"), None)
            .await
            .unwrap();
        // 键以 -pNNN 结尾（后面没有窗后缀）的形态同样排除
        b.upsert_transcript_tristate_timed(&nt("doc-b-p002", "PDF 分块键段正文（无窗后缀）"), None)
            .await
            .unwrap();
        let plain = b
            .upsert_transcript_tristate_timed(
                &nt("my-plugin-w001", "键里带横线加 p 的普通会话段"),
                None,
            )
            .await
            .unwrap()
            .record;
        let _purged = b
            .upsert_transcript_tristate_timed(&nt("s-purge", "将被清理的段正文"), None)
            .await
            .unwrap()
            .record;
        let vectored = b
            .upsert_transcript_tristate_timed(&nt("s-vec", "已有向量的段正文"), None)
            .await
            .unwrap()
            .record;
        b.transcript_upsert_vec(&vectored.id, &[0.1, 0.9])
            .await
            .unwrap();
        assert_eq!(
            b.tombstone_transcript_sessions(
                "default",
                "mac1",
                &["s-purge".to_string()],
                "2026-12-12T00:00:00.000000000Z"
            )
            .await
            .unwrap(),
            vec![_purged.id.clone()],
            "[{name}] 夹具：一条行被墓碑化"
        );

        let missing = b.transcripts_without_vector(None, 100).await.unwrap();
        let mut expect = vec![live.id.clone(), plain.id.clone()];
        expect.sort();
        assert_eq!(
            missing.iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
            expect,
            "[{name}] 只有可入索引且缺向量的活段，按 id 升序"
        );
        // 游标分页：一页一行顺着游标取下去恰好不重不漏（游标失效会反复
        // 取回第一行）；尾后 → 空
        let mut walked: Vec<String> = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..=expect.len() {
            let page = b
                .transcripts_without_vector(after.as_deref(), 1)
                .await
                .unwrap();
            let Some(last) = page.last() else {
                break;
            };
            walked.push(last.id.clone());
            after = Some(last.id.clone());
        }
        assert_eq!(walked, expect, "[{name}] 游标分页不重不漏");
        for t in &missing {
            let want = if t.id == live.id { &live } else { &plain };
            assert_eq!(t.content, want.content, "[{name}] 返回完整行");
            assert_eq!(t.session_id, want.session_id, "[{name}]");
        }

        assert_eq!(
            b.transcripts_without_vector(None, 1).await.unwrap().len(),
            1,
            "[{name}] limit 生效"
        );
        assert!(
            b.transcripts_without_vector(None, 0)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] limit=0 → 空"
        );

        b.transcript_upsert_vec(&live.id, &[0.9, 0.1])
            .await
            .unwrap();
        assert_eq!(
            b.transcripts_without_vector(None, 100)
                .await
                .unwrap()
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec![plain.id.as_str()],
            "[{name}] 补上向量后退出缺行集"
        );
    }
}

/// 段向量写入的生产形态（采集联动 / 回填 / 强制重嵌）：只对在场且未清理
/// 的段行写——段行缺席（重采后旧 id 已删）或已清理时返回 false 且不落任何
/// 行（不建占位行、不留向量）；在场的活段写入并返回 true，重写覆盖。
#[tokio::test]
async fn transcript_upsert_vec_live_writes_only_for_live_rows() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let live = b
            .upsert_transcript_tristate_timed(&nt("s-live2", "活段正文"), None)
            .await
            .unwrap()
            .record;
        let purged = b
            .upsert_transcript_tristate_timed(&nt("s-purge2", "将被清理的段正文"), None)
            .await
            .unwrap()
            .record;
        assert_eq!(
            b.tombstone_transcript_sessions(
                "default",
                "mac1",
                &["s-purge2".to_string()],
                "2026-12-12T00:00:00.000000000Z"
            )
            .await
            .unwrap(),
            vec![purged.id.clone()],
            "[{name}] 夹具：一条行被清理"
        );

        assert!(
            !b.transcript_upsert_vec_live("ghost-after-recapture", &[0.1, 0.9])
                .await
                .unwrap(),
            "[{name}] 段行缺席：不写"
        );
        assert!(
            !b.transcript_upsert_vec_live(&purged.id, &[0.1, 0.9])
                .await
                .unwrap(),
            "[{name}] 已清理的段：不写"
        );

        let all = b.unprocessed_transcripts(None, 100, true).await.unwrap();
        assert!(
            all.iter().all(|t| t.id != "ghost-after-recapture"),
            "[{name}] 不得造出占位行"
        );
        let hits = b
            .transcript_knn(&[0.1f32, 0.9], 10, "default", None)
            .await
            .unwrap();
        assert!(
            hits.iter().all(|(id, _)| *id != purged.id),
            "[{name}] 已清理的段没有向量"
        );

        assert!(
            b.transcript_upsert_vec_live(&live.id, &[0.1, 0.9])
                .await
                .unwrap(),
            "[{name}] 活段：写入"
        );
        assert!(
            b.transcript_knn(&[0.1f32, 0.9], 10, "default", None)
                .await
                .unwrap()
                .iter()
                .any(|(id, _)| *id == live.id),
            "[{name}] 活段的向量可检"
        );
        assert!(
            b.transcripts_without_vector(None, 100)
                .await
                .unwrap()
                .iter()
                .all(|t| t.id != live.id),
            "[{name}] 已退出缺行集"
        );
        assert!(
            b.transcript_upsert_vec_live(&live.id, &[0.9, 0.1])
                .await
                .unwrap(),
            "[{name}] 重写覆盖"
        );
        assert!(
            b.transcript_knn(&[0.9f32, 0.1], 10, "default", None)
                .await
                .unwrap()
                .iter()
                .any(|(id, _)| *id == live.id),
            "[{name}] 覆盖后的向量可检"
        );
    }
}

/// 记忆 id 的游标枚举（强制重嵌的扫描入口）：按 id 升序、游标之后的至多
/// `limit` 条；从头取两页恰好不重不漏；尾后 → 空；limit=0 → 空。
#[tokio::test]
async fn memory_ids_after_pages_in_id_order() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut ids: Vec<String> = Vec::new();
        for i in 0..3 {
            ids.push(
                b.add_memory(&nm(&format!("游标枚举记忆 {i}")))
                    .await
                    .unwrap()
                    .id,
            );
        }
        ids.sort();
        let page1 = b.memory_ids_after(None, 2).await.unwrap();
        assert_eq!(page1, ids[..2], "[{name}] 第一页");
        let page2 = b.memory_ids_after(Some(&ids[1]), 2).await.unwrap();
        assert_eq!(page2, ids[2..], "[{name}] 第二页（游标之后）");
        assert!(
            b.memory_ids_after(Some(&ids[2]), 2)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 尾后 → 空"
        );
        assert!(
            b.memory_ids_after(None, 0).await.unwrap().is_empty(),
            "[{name}] limit=0 → 空"
        );
    }
}

// ---- KNN 双后端参数化（同一断言集，sqlite-vec / pgvector 都绿） ----

/// 零查询向量（余弦无定义）：pgvector 返回 NaN 距离、sqlite-vec 返回
/// NULL 距离——knn 统一映射为 0.0 分，双后端同语义。
#[tokio::test]
async fn knn_zero_query_vector_maps_to_zero_scores() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut m1s = nm("零查询命中一");
        m1s.status = MemoryStatus::Active;
        let m1 = b.add_memory(&m1s).await.unwrap();
        let mut m2s = nm("零查询命中二");
        m2s.status = MemoryStatus::Active;
        let m2 = b.add_memory(&m2s).await.unwrap();
        b.upsert_vector(&m1.id, 2, &[0.99, 0.1]).await.unwrap();
        b.upsert_vector(&m2.id, 2, &[0.1, 0.99]).await.unwrap();
        let top = b.knn(&[0.0, 0.0], 2, &KnnFilter::visible()).await.unwrap();
        assert_eq!(top.len(), 2, "[{name}] 零查询不丢行");
        for (id, score) in &top {
            assert!(
                score.abs() <= 1e-5,
                "[{name}] {id} 零查询应记 0.0 分，得 {score}"
            );
        }
    }
}

/// 已清理（tombstone）的段不进段近邻：它的向量行若还在库里（摘索引
/// 失败、升级前孤儿清理留下的存量），不得占近邻名额。占位行
/// （machine / session_id 为 NULL）不受这道过滤影响。
#[tokio::test]
async fn transcript_knn_skips_purged_segments_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let live = b
            .upsert_transcript_tristate_timed(&nt("s-knn-live", "近邻活段正文"), None)
            .await
            .unwrap()
            .record;
        let gone = b
            .upsert_transcript_tristate_timed(&nt("s-knn-gone", "将被清理的近邻段正文"), None)
            .await
            .unwrap()
            .record;
        for r in [&live, &gone] {
            b.transcript_upsert_vec(&r.id, &[0.9, 0.1]).await.unwrap();
        }
        // 占位行：向量先于段行入库时的形态，近邻照常返回
        b.transcript_upsert_vec("ph-knn-purge-0001", &[0.9, 0.1])
            .await
            .unwrap();
        b.tombstone_transcript_sessions(
            "default",
            "mac1",
            &["s-knn-gone".to_string()],
            "2026-12-13T00:00:00.000000000Z",
        )
        .await
        .unwrap();

        let mut hits: Vec<String> = b
            .transcript_knn(&[0.9, 0.1], 10, "default", None)
            .await
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        hits.sort();
        let mut want = vec![live.id.clone(), "ph-knn-purge-0001".to_string()];
        want.sort();
        assert_eq!(hits, want, "[{name}] 已清理的段不占近邻名额，占位行照常");
        // 时间区间形态走同一道过滤
        let ranged = b
            .transcript_knn(
                &[0.9, 0.1],
                10,
                "default",
                Some(&crate::backend::TimeRange {
                    since: Some("2000-01-01T00:00:00Z".into()),
                    until: Some("2100-01-01T00:00:00Z".into()),
                }),
            )
            .await
            .unwrap();
        assert!(
            ranged.iter().all(|(id, _)| *id != gone.id),
            "[{name}] 带时间区间同样不返回已清理的段"
        );
    }
}

/// 查询向量维度与库内固定维度不符 → 明确报错（两后端同口径）。
#[tokio::test]
async fn knn_rejects_dim_mismatch() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let err = b
            .knn(&[0.1, 0.2, 0.3], 1, &KnnFilter::visible())
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("dims"),
            "[{name}] 维度不符应明确报错：{err:#}"
        );
    }
}

/// 验收（knn 层，双后端同一断言集）：被过滤项占满 top-k 槽时，
/// 两后端都能召回窗口外的合格项。35 条 scope=team:eng 的 pending 填充
/// 项向量全部贴近查询、1 条 scope=personal:hjx 的 active 合格项向量远
/// ——k=30 时无 pre-filter 的 top-30 槽全被填充项占用、过滤后清零；
/// pre-filter 后（PG SQL 下推 / sqlite-vec over-fetch 扩窗）合格项
/// 必须召回。附带 status 维度（35 条 pending 对 statuses=[active] 不可
/// 见）与常规召回不受影响的对照。
#[tokio::test]
async fn knn_prefilter_recalls_qualified_beyond_filtered_topk() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let query = [0.95f32, 0.15];
        // 35 条填充项：scope=team:eng、pending、向量贴近查询
        for i in 0..35 {
            let mut filler = nm(&format!("填充正文编号{i:02}：连接池与前端构建"));
            filler.scope = "team:eng".into();
            let m = b.add_memory(&filler).await.unwrap();
            b.upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
                .await
                .unwrap();
        }
        // 唯一合格项：scope=personal:hjx、active、向量远
        let mut qual = nm("合格正文：饮食与运动记录");
        qual.status = MemoryStatus::Active;
        qual.scope = "personal:hjx".into();
        let qualified = b.add_memory(&qual).await.unwrap();
        b.upsert_vector(&qualified.id, 2, &[0.1, 0.99])
            .await
            .unwrap();

        // scope 过滤（显式 [active,pending] 全集：本用例测 pre-filter
        // 扩窗机制，可见集显式声明以与缺省语义解耦）：合格项必须召回
        let f = KnnFilter {
            scope: Some(vec!["personal:hjx".into()]),
            statuses: vec![MemoryStatus::Active, MemoryStatus::Pending],
            type_: None,
        };
        let hits = b.knn(&query, 30, &f).await.unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![qualified.id.as_str()],
            "[{name}] 过滤项占满 top-30 时窗口外合格项必须召回"
        );

        // status 维度：35 条 pending 填充项对 statuses=[active] 不可见
        let f = KnnFilter {
            statuses: vec![MemoryStatus::Active],
            ..KnnFilter::visible()
        };
        let hits = b.knn(&query, 30, &f).await.unwrap();
        assert_eq!(hits.len(), 1, "[{name}] pending 填充项不得经 KNN 浮现");
        assert_eq!(hits[0].0, qualified.id, "[{name}]");

        // 对照：过滤与目标集一致（scope=team:eng + 全集）→ top-30 照常取满
        let f = KnnFilter {
            scope: Some(vec!["team:eng".into()]),
            statuses: vec![MemoryStatus::Active, MemoryStatus::Pending],
            type_: None,
        };
        let hits = b.knn(&query, 30, &f).await.unwrap();
        assert_eq!(hits.len(), 30, "[{name}] 目标集充足时 top-k 不缺");

        // 空状态集（conflict/archived 归一）→ 无行
        let f = KnnFilter::default();
        assert!(
            b.knn(&query, 30, &f).await.unwrap().is_empty(),
            "[{name}] 空状态集应零召回"
        );
    }
}

// ---- 快照（trait 契约：产物存在非空；恢复语义各后端独测） ----

/// dims 在 connect 固定——upsert 携不同维度 → 明确报错
/// （SQLite 版 dim 逐行可变是单文件实现细节，PG 侧由建表 typmod 收口）。
#[tokio::test]
async fn pg_upsert_vector_rejects_dim_mismatch() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，维度用例跳过");
        return;
    };
    let s = &case.store;
    let m = s.add_memory(&nm("维度不符拒绝写入的记忆")).await.unwrap();
    s.upsert_vector(&m.id, 2, &[0.5, 0.5]).await.unwrap();
    let err = s
        .upsert_vector(&m.id, 3, &[0.0, 0.5, 1.0])
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("dims"),
        "维度不符应明确报错：{err:#}"
    );
}

/// 语料行（过滤矩阵/命中集用）：字段全显式（不复用 `nm` 的缺省——
/// 矩阵需要交错分布）。
fn matrix_mem(
    body: &str,
    type_: MemoryType,
    status: MemoryStatus,
    scope: &str,
    title: Option<&str>,
) -> NewMemory {
    NewMemory {
        type_,
        scope: scope.into(),
        title: title.map(str::to_string),
        body: body.into(),
        confidence: 0.6,
        status,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

/// 通道分叉基础矩阵（无需容器）：sqlite 恒 false + 显式覆盖 `None`；
/// 15436（pgvector，无 pg_search）显式 tantivy → false + `None`；
/// 15433（pg_search）→ true + `Some`。
#[tokio::test]
async fn bm25_native_flags_and_default_fallback() {
    // sqlite：恒 false；显式 Ok(None) 覆盖（回落 tantivy 的语义源——
    // 批 11 起 trait 零缺省实现，覆盖体承担原默认体语义）
    let dir = tempfile::tempdir().unwrap();
    let sqlite = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
    assert!(!sqlite.bm25_native(), "sqlite 恒本地 tantivy");
    assert!(
        sqlite
            .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
            .await
            .unwrap()
            .is_none(),
        "sqlite 显式覆盖返回 None（回落 tantivy）"
    );
    // 15436：tantivy 逃生舱 → false + None（本地 tantivy 现状）
    if let Some(case) = pg_only().await {
        let pg = &case.store;
        assert!(!pg.bm25_native(), "tantivy 逃生舱不承担内置 BM25");
        assert!(
            pg.bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
                .await
                .unwrap()
                .is_none(),
            "逃生舱 bm25_search → None（门面回落本地 tantivy）"
        );
    } else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，tantivy 逃生舱断言跳过");
    }
    // 15433：pg_search 主路径 → true + Some
    if let Some(case) = pgsearch_only().await {
        let pgs = &case.store;
        assert!(pgs.bm25_native(), "pg_search 模式承担内置 BM25");
        let hits = pgs
            .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
            .await
            .unwrap()
            .expect("pg_search 模式返回 Some");
        assert!(hits.is_empty(), "空库 0 命中（不报错）");
    } else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pgsearch 断言跳过");
    }
}

/// Bm25Backend::parse 矩阵（serve/cli 两入口同源收口的语义源）+ 版本
/// 代际判定纯函数：未知值报错；0.25 边界（含）/0.24（不含）
/// /1.x（major 优先）；垃圾串 fail-closed。
#[test]
fn bm25_backend_parse_and_extversion_matrix() {
    assert_eq!(
        Bm25Backend::parse("pg_search").unwrap(),
        Bm25Backend::PgSearch
    );
    assert_eq!(Bm25Backend::parse("tantivy").unwrap(), Bm25Backend::Tantivy);
    for bad in ["lucene", "", "PG_SEARCH", "pgsearch"] {
        let err = Bm25Backend::parse(bad).unwrap_err();
        assert!(
            format!("{err:#}").contains(bad),
            "未知取值错误应回显原值：{err:#}"
        );
    }
    assert_eq!(Bm25Backend::PgSearch.as_str(), "pg_search");
    assert_eq!(Bm25Backend::Tantivy.as_str(), "tantivy");
    // extversion 代际（≥ 0.25）
    assert!(extversion_at_least("0.27.0", 0, 25));
    assert!(extversion_at_least("0.25.0", 0, 25), "边界含");
    assert!(extversion_at_least("1.0.0", 0, 25), "major 优先");
    assert!(extversion_at_least("0.27", 0, 25), "两段式");
    assert!(!extversion_at_least("0.24.9", 0, 25));
    assert!(!extversion_at_least("0.17.2", 0, 25), "旧 API 代际");
    assert!(!extversion_at_least("garbage", 0, 25), "垃圾串 fail-closed");
}

/// 过滤下推矩阵（trait 面直调 `bm25_search`）：status 归一（默认
/// active|pending / 显式单态 / conflict 空集 0 命中）、scope 精确与
/// 尾星前缀（substr 等值，非 LIKE）、type 等值、发生时间闭区间（缺值回落 created_at）
/// 两端恰好命中、纯星 Invalid。
#[tokio::test]
async fn pgsearch_bm25_filter_pushdown_matrix() {
    let Some(case) = pgsearch_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，过滤下推矩阵跳过");
        return;
    };
    let pgs = &case.store;
    // 插入序 = created_at 严格升序（行间 2ms，PG µs 精度确定性分隔）
    let s1 = pgs
        .add_memory(&matrix_mem(
            "过滤矩阵正文连接耗尽甲",
            MemoryType::Semantic,
            MemoryStatus::Active,
            "team:eng",
            None,
        ))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let s2 = pgs
        .add_memory(&matrix_mem(
            "过滤矩阵正文连接耗尽乙",
            MemoryType::Semantic,
            MemoryStatus::Pending,
            "team:eng:be",
            None,
        ))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let s3 = pgs
        .add_memory(&matrix_mem(
            "过滤矩阵正文连接耗尽丙",
            MemoryType::Procedural,
            MemoryStatus::Active,
            "team:ops",
            None,
        ))
        .await
        .unwrap();
    let s4 = pgs
        .add_memory(&matrix_mem(
            "过滤矩阵正文连接耗尽丁",
            MemoryType::Semantic,
            MemoryStatus::Conflict,
            "personal:hjx",
            None,
        ))
        .await
        .unwrap();
    let _ = s4;
    let tokens = vec!["连接".to_string(), "耗尽".to_string()];
    async fn ids_of(pgs: &PgStore, tokens: &[String], f: &MemFilter) -> Vec<String> {
        let mut ids: Vec<String> = pgs
            .bm25_search(tokens, f, 20)
            .await
            .unwrap()
            .expect("pg_search Some")
            .into_iter()
            .map(|h| h.id)
            .collect();
        ids.sort();
        ids
    }
    let expect = |ms: &[&Memory]| -> Vec<String> {
        let mut v: Vec<String> = ms.iter().map(|m| m.id.clone()).collect();
        v.sort();
        v
    };

    // 默认：仅 active 可见（s2 pending / s4 conflict 不可见——R-B15-1）
    assert_eq!(
        ids_of(pgs, &tokens, &MemFilter::default()).await,
        expect(&[&s1, &s3]),
        "默认过滤：pending 与 conflict 均不可见"
    );
    // status 显式
    let f = MemFilter {
        status: Some(MemoryStatus::Active),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s1, &s3]),
        "status=Active"
    );
    let f = MemFilter {
        status: Some(MemoryStatus::Pending),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s2]),
        "status=Pending"
    );
    let f = MemFilter {
        status: Some(MemoryStatus::Conflict),
        ..MemFilter::default()
    };
    assert!(
        ids_of(pgs, &tokens, &f).await.is_empty(),
        "conflict 空集 → 0 命中"
    );
    // scope 精确 / 前缀
    let f = MemFilter {
        scope: Some(vec!["team:eng".into()]),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s1]),
        "scope 精确等值"
    );
    let f = MemFilter {
        scope: Some(vec!["team:eng*".into()]),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s1]),
        "scope 前缀在默认（active）面命中精确段"
    );
    // 前缀展开命中子树的证据经显式 pending 通道（s2=team:eng:be pending）
    let f = MemFilter {
        scope: Some(vec!["team:eng*".into()]),
        status: Some(MemoryStatus::Pending),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s2]),
        "scope 前缀命中子树（显式 pending 面）"
    );
    // type
    let f = MemFilter {
        type_: Some(vec![MemoryType::Procedural]),
        ..MemFilter::default()
    };
    assert_eq!(ids_of(pgs, &tokens, &f).await, expect(&[&s3]), "type 等值");
    // 发生时间闭区间：两端恰好命中。默认面（active 集）：since=s2 →
    // {s3}、until=s2 → {s1}；s2（pending）的闭边界证据经显式 status 通道
    let r = crate::backend::TimeRange::parse_opt(Some(s2.created_at.as_str()), None)
        .unwrap()
        .unwrap();
    let f = MemFilter {
        time: Some(r.clone()),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s3]),
        "since 闭下界恰好命中（默认 active 面）"
    );
    let f = MemFilter {
        time: Some(r),
        status: Some(MemoryStatus::Pending),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s2]),
        "since 闭下界含 pending 边界行（显式面）"
    );
    let r = crate::backend::TimeRange::parse_opt(None, Some(s2.created_at.as_str()))
        .unwrap()
        .unwrap();
    let f = MemFilter {
        time: Some(r.clone()),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s1]),
        "until 闭上界恰好命中（默认 active 面）"
    );
    let f = MemFilter {
        time: Some(r),
        status: Some(MemoryStatus::Pending),
        ..MemFilter::default()
    };
    assert_eq!(
        ids_of(pgs, &tokens, &f).await,
        expect(&[&s2]),
        "until 闭上界含 pending 边界行（显式面）"
    );
    // 纯星 → Invalid（与 tantivy/knn 同 400 语义）
    let f = MemFilter {
        scope: Some(vec!["*".into()]),
        ..MemFilter::default()
    };
    let err = pgs.bm25_search(&tokens, &f, 10).await.unwrap_err();
    assert!(
        err.downcast_ref::<CoreError>().is_some(),
        "纯星应 CoreError：{err:#}"
    );
}

/// pg_search 下推的时间谓词换轴：since / until 作用在发生时间上
/// （`COALESCE(occurred_at, created_at)`）——创建在今日、发生在 2024-03 的行
/// 被 2024-03 窗命中、被今日窗剔除；缺省行（发生 = 创建 = 今日）反之。
#[tokio::test]
async fn pgsearch_time_filter_uses_occurred_at() {
    let Some(case) = pgsearch_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，时间换轴用例跳过");
        return;
    };
    let pgs = &case.store;

    async fn ids_between(
        pgs: &PgStore,
        tokens: &[String],
        since: &str,
        until: &str,
    ) -> Vec<String> {
        let r = crate::backend::TimeRange::parse_opt(Some(since), Some(until))
            .unwrap()
            .unwrap();
        let f = MemFilter {
            time: Some(r),
            ..MemFilter::default()
        };
        let mut ids: Vec<String> = pgs
            .bm25_search(tokens, &f, 20)
            .await
            .unwrap()
            .expect("pg_search Some")
            .into_iter()
            .map(|h| h.id)
            .collect();
        ids.sort();
        ids
    }

    let mut early = matrix_mem(
        "时间换轴正文连接耗尽甲",
        MemoryType::Semantic,
        MemoryStatus::Active,
        "team:eng",
        None,
    );
    early.occurred_at = Some("2024-03-01T00:00:00.000000000Z".into());
    let early = pgs.add_memory(&early).await.unwrap();
    let fresh = pgs
        .add_memory(&matrix_mem(
            "时间换轴正文连接耗尽乙",
            MemoryType::Semantic,
            MemoryStatus::Active,
            "team:eng",
            None,
        ))
        .await
        .unwrap();
    let tokens = vec!["连接".to_string(), "耗尽".to_string()];
    let now = chrono::Utc::now();
    let (today_since, today_until) = (
        (now - chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        (now + chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
    );
    assert_eq!(
        ids_between(pgs, &tokens, "2024-03-01T00:00:00Z", "2024-03-01T23:59:59Z").await,
        vec![early.id.clone()],
        "发生时间窗命中创建在今日的行"
    );
    assert_eq!(
        ids_between(pgs, &tokens, &today_since, &today_until).await,
        vec![fresh.id.clone()],
        "今日窗剔除发生在 2024-03 的行"
    );
}

/// （旁锚）：pg_search 引擎通道的 token 传法**无独立 DSL
/// 解析面**——`|||` 数组元素按字面 term 匹配（容器实证 15433：`连*`/
/// `title:连接`/`"连接"` 均不解释不报错），DSL 炸只存在于本地
/// tantivy 严格解析口。本用例锁该字面量语义：DSL 语法字符承载 token
/// 恒 Ok（空或字面命中），防未来换 `|||` 形态时引入解析面而回归。
#[tokio::test]
async fn pgsearch_bm25_dsl_bearing_tokens_never_error() {
    let Some(case) = pgsearch_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，DSL token 字面量锁跳过");
        return;
    };
    let pgs = &case.store;
    let anchor = pgs
        .add_memory(&matrix_mem(
            "连接耗尽时的排查与重试手册",
            MemoryType::Semantic,
            MemoryStatus::Active,
            "team:eng",
            None,
        ))
        .await
        .unwrap();
    // 实证 DSL 炸样本的 token 形态（jieba 切分产物含独立标点与
    // 字段前缀词）——字面量语义下不炸：Ok(Some(空)) 或字面命中
    for tokens in [
        vec![":".to_string()],
        vec!["\"".to_string()],
        vec!["[".to_string()],
        vec!["personal:hjx".to_string()],
        vec!["error".to_string(), ":".to_string(), "连接".to_string()],
        vec!["AND".to_string()],
    ] {
        let hits = pgs
            .bm25_search(&tokens, &MemFilter::default(), 10)
            .await
            .unwrap_or_else(|e| panic!("pg_search 通道 DSL token 不得 Err：{tokens:?} -> {e:#}"))
            .expect("pg_search Some");
        assert!(
            hits.iter().all(|h| h.id == anchor.id),
            "字面量语义：至多命中字面锚点行：{tokens:?}"
        );
    }
    // 字面命中对照：混着独立 `:` token 的合法词仍按字面召回锚点行
    let hits = pgs
        .bm25_search(
            &["error".to_string(), ":".to_string(), "连接".to_string()],
            &MemFilter::default(),
            10,
        )
        .await
        .unwrap()
        .expect("pg_search Some");
    assert!(
        hits.iter().any(|h| h.id == anchor.id),
        "坏 token 不得拖垮字面合法词召回（`连接` 命中锚点行）"
    );
}

/// 空 token 数组 → `Some(vec![])`（0 命中短路，与 tantivy 空查询
/// 语义对齐）；有行有词时非空对照。
#[tokio::test]
async fn pgsearch_bm25_empty_tokens_short_circuit() {
    let Some(case) = pgsearch_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，空 token 短路跳过");
        return;
    };
    let pgs = &case.store;
    pgs.add_memory(&matrix_mem(
        "空token短路正文锚点连接",
        MemoryType::Semantic,
        MemoryStatus::Active,
        "team:eng",
        None,
    ))
    .await
    .unwrap();
    let hits = pgs
        .bm25_search(&[], &MemFilter::default(), 10)
        .await
        .unwrap()
        .expect("pg_search Some");
    assert!(hits.is_empty(), "空 token 数组 = 0 命中");
    // 查询串分词为空（纯空白）同款短路经门面 tokenize_query 承担，
    // 此处直锚 store 面：同词非空命中对照
    let hits = pgs
        .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
        .await
        .unwrap()
        .expect("pg_search Some");
    assert_eq!(hits.len(), 1, "非空 token 对照命中");
}

/// UPDATE（pending→active→conflict）与 DELETE 后即时可见（写路径
/// 零改动——pg_search 索引随语句即时维护，容器实证的测试锚定）。
#[tokio::test]
async fn pgsearch_bm25_update_delete_immediate_visibility() {
    let Some(case) = pgsearch_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，UPDATE/DELETE 可见性跳过");
        return;
    };
    let pgs = &case.store;
    let m = pgs
        .add_memory(&matrix_mem(
            "状态流转可见性正文锚点连接",
            MemoryType::Semantic,
            MemoryStatus::Pending,
            "team:eng",
            None,
        ))
        .await
        .unwrap();
    let tokens = vec!["连接".to_string()];
    let hit_ids = || async {
        pgs.bm25_search(&tokens, &MemFilter::default(), 10)
            .await
            .unwrap()
            .expect("pg_search Some")
            .into_iter()
            .map(|h| h.id)
            .collect::<Vec<_>>()
    };
    // R-B15-1：pending 默认不可见，显式 status 可查（管理面）
    assert!(hit_ids().await.is_empty(), "pending 默认不可见");
    let pf = MemFilter {
        status: Some(MemoryStatus::Pending),
        ..MemFilter::default()
    };
    let pending_ids = pgs
        .bm25_search(&tokens, &pf, 10)
        .await
        .unwrap()
        .expect("pg_search Some")
        .into_iter()
        .map(|h| h.id)
        .collect::<Vec<_>>();
    assert_eq!(pending_ids, vec![m.id.clone()], "pending 显式可查");

    // pending → active：仍命中（UPDATE 后即时）
    pgs.set_status(&m.id, MemoryStatus::Active, "human:hjx", "批准", None)
        .await
        .unwrap();
    assert_eq!(hit_ids().await, vec![m.id.clone()], "active 后即时仍命中");

    // active → conflict：即时不可见
    pgs.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾", None)
        .await
        .unwrap();
    assert!(hit_ids().await.is_empty(), "conflict 后即时不可见");

    // 翻回 active：命中恢复
    pgs.set_status(&m.id, MemoryStatus::Active, "human:hjx", "复核恢复", None)
        .await
        .unwrap();
    assert_eq!(hit_ids().await, vec![m.id.clone()], "翻回 active 命中恢复");

    // DELETE（物理删，经 SQL——DAO 无删除口；先清版本链快照避免 FK）
    sqlx::query("DELETE FROM memory_versions WHERE memory_id = $1")
        .bind(&m.id)
        .execute(&pgs.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM memories WHERE id = $1")
        .bind(&m.id)
        .execute(&pgs.pool)
        .await
        .unwrap();
    assert!(hit_ids().await.is_empty(), "DELETE 后即时消失");
}

/// Rust tiebreak 确定性（spec §12.12-4）：SQL 只排 score（TopK 下推），
/// 同分行库内序不定——`(score DESC, id ASC)` 由 Rust 侧稳定排序承担。
/// 三条完全同构正文（等长同词频 → BM25 精确同分）必须按 id 升序返回。
#[tokio::test]
async fn pgsearch_bm25_tiebreak_same_score_id_asc() {
    let Some(case) = pgsearch_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，tiebreak 确定性跳过");
        return;
    };
    let pgs = &case.store;
    let mut ids = Vec::new();
    for i in 0..3 {
        let m = pgs
            .add_memory(&matrix_mem(
                "同分判定正文完全一致锚点词组",
                MemoryType::Semantic,
                MemoryStatus::Active,
                &format!("team:tie{i}"),
                None,
            ))
            .await
            .unwrap();
        ids.push(m.id);
    }
    let mut sorted_ids = ids.clone();
    sorted_ids.sort();
    let hits = pgs
        .bm25_search(
            &["锚点".to_string(), "词组".to_string()],
            &MemFilter::default(),
            10,
        )
        .await
        .unwrap()
        .expect("pg_search Some");
    assert_eq!(hits.len(), 3, "三条同构正文全命中");
    // 同分锚定（等长同词频 → BM25 同分；f32 舍入容差）
    for w in hits.windows(2) {
        assert!(
            (w[0].score - w[1].score).abs() < 1e-5,
            "语料前提：同构正文应同分（{:?}）",
            hits.iter().map(|h| h.score).collect::<Vec<_>>()
        );
    }
    // tiebreak：同分 id 升序
    assert_eq!(
        hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        sorted_ids,
        "同分必须按 id 升序（Rust 侧确定性 tiebreak）"
    );
    // 顺序断言仅同后端内：同库重复查询序稳定
    let again = pgs
        .bm25_search(
            &["锚点".to_string(), "词组".to_string()],
            &MemFilter::default(),
            10,
        )
        .await
        .unwrap()
        .expect("pg_search Some");
    assert_eq!(
        again.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        "同后端重复查询序稳定"
    );
}

/// title NULL 行：body 命中不受影响（`title ||| $1` 对 NULL 安全）；
/// 仅 title 含词的查询不误伤 NULL 行。
#[tokio::test]
async fn pgsearch_bm25_null_title_rows() {
    let Some(case) = pgsearch_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，NULL title 行为跳过");
        return;
    };
    let pgs = &case.store;
    let null_title = pgs
        .add_memory(&matrix_mem(
            "空标题正文包含连接锚点",
            MemoryType::Semantic,
            MemoryStatus::Active,
            "team:eng",
            None,
        ))
        .await
        .unwrap();
    let titled = pgs
        .add_memory(&matrix_mem(
            "正文不含查询词的内容",
            MemoryType::Semantic,
            MemoryStatus::Active,
            "team:eng",
            // ASCII 锚点：两侧 jieba 均整词保留（中文复合词有子词召回差）
            Some("uniquetitle"),
        ))
        .await
        .unwrap();
    // body 词：NULL title 行照常命中（OR 右支 body 命中即真）
    let hits = pgs
        .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
        .await
        .unwrap()
        .expect("pg_search Some");
    assert_eq!(
        hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        vec![null_title.id.clone()],
        "NULL title 行经 body 命中"
    );
    // title 词：只命中 titled 行，NULL title 行不参与不报错
    let hits = pgs
        .bm25_search(&["uniquetitle".to_string()], &MemFilter::default(), 10)
        .await
        .unwrap()
        .expect("pg_search Some");
    assert_eq!(
        hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
        vec![titled.id.clone()],
        "title 词只命中有标题行"
    );
}

/// connect 建索引 + 自愈（spec §12.12-5）：pg_search 模式 connect 后
/// `idx_memories_bm25` 在场且版本账记 9；DROP INDEX 后重连自愈重建。
/// 对照（15436，tantivy 逃生舱）：账照记 9 但不建索引、`bm25_native`
/// false（条件分叉）。
#[tokio::test]
async fn pgsearch_index_created_and_self_heals() {
    if let Ok(dsn) = std::env::var("LINGTAI_TEST_PGSEARCH_DSN") {
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::PgSearch)
            .await
            .unwrap();
        s.truncate_for_test().await.unwrap();
        async fn has_idx(pool: &PgPool) -> bool {
            sqlx::query("SELECT 1 FROM pg_indexes WHERE indexname = 'idx_memories_bm25'")
                .fetch_optional(pool)
                .await
                .unwrap()
                .is_some()
        }
        assert!(
            has_idx(&s.pool).await,
            "pg_search 模式 connect 应建 idx_memories_bm25"
        );
        // 2026-12-02 迁移截断：版本账为基线单行（不再逐版记 9）
        let rows: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations")
            .fetch_one(&s.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(rows, 1, "版本账基线单行（含 bm25 通道记账）");

        // DROP INDEX → 重连自愈重建（索引为 BM25 通道硬依赖）
        sqlx::query("DROP INDEX idx_memories_bm25")
            .execute(&s.pool)
            .await
            .unwrap();
        drop(s);
        let s2 = PgStore::connect(&dsn, 2, Bm25Backend::PgSearch)
            .await
            .unwrap();
        assert!(
            has_idx(&s2.pool).await,
            "索引缺失时 connect 自愈重建（spec §12.12-5）"
        );
        // 自愈后检索通道可用（heal→search e2e）
        let m = s2
            .add_memory(&matrix_mem(
                "自愈后检索正文连接锚点",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                None,
            ))
            .await
            .unwrap();
        let hits = s2
            .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
            .await
            .unwrap()
            .expect("pg_search Some");
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![m.id.clone()],
            "自愈索引上 BM25 命中"
        );
    }

    // 对照：15436 tantivy 逃生舱——账记 9 但不建索引
    if let Ok(dsn2) = std::env::var("LINGTAI_TEST_PG_DSN") {
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn2, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        let has: bool = sqlx::query(
            "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE indexname = 'idx_memories_bm25')",
        )
        .fetch_one(&s.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
        assert!(!has, "tantivy 逃生舱不建 bm25 索引（不探测不建）");
        // 2026-12-02 迁移截断：tantivy 逃生舱的「照记 v9」语义并入基线
        // 单行（模式-账解耦由基线统一承载，不再逐版可见）
        let rows: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations")
            .fetch_one(&s.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(rows, 1, "tantivy 逃生舱基线照记单行（模式-账解耦并入）");
    } else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，tantivy 逃生舱对照跳过");
    }
}
