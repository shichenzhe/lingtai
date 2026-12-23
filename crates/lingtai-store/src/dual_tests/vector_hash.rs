//! 向量内容哈希的双后端等价用例：带哈希的条件写、掉队扫描、无条件写清哈希、
//! 两侧哈希算式一致。设计见 docs/specs/2026-12-23-vector-content-hash.md §二。

use super::harness::*;
use crate::backend::StoreBackend;
use lingtai_types::model::{Memory, NewMemory};

/// 带指定标题的夹具行（`nm` 的缺省标题是 "t"）。
fn titled(title: Option<&str>, body: &str) -> NewMemory {
    let mut m = nm(body);
    m.title = title.map(str::to_string);
    m
}

/// 该行库内的向量；没有向量行时是空向量。
async fn vec_of(b: &dyn StoreBackend, id: &str) -> Vec<f32> {
    b.get_all_vectors()
        .await
        .unwrap()
        .into_iter()
        .find(|(v_id, ..)| v_id == id)
        .map(|(_, _, v)| v)
        .unwrap_or_default()
}

/// 只改正文（整体更新），返回库内的行。
async fn rebody(b: &dyn StoreBackend, m: &Memory, body: &str) -> Memory {
    b.update_memory(
        m.id.as_str(),
        &titled(m.title.as_deref(), body),
        "human:hjx",
        "edit",
    )
    .await
    .unwrap()
}

/// 条件写只认「该行此刻的内容」：内容没变 → 写入且不掉队；读后标题变了 / 正文变了 →
/// 不写、原向量不动、该行进掉队扫描；行已不在 → 不写、不留孤儿向量；维度守卫照旧。
#[tokio::test]
async fn vector_if_content_write_guards_on_the_current_row_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b
            .add_memory(&titled(Some("标题甲"), "正文甲"))
            .await
            .unwrap();
        assert!(
            b.upsert_vector_if_content(&m.id, 2, &[0.9, 0.1], m.title.as_deref(), &m.body)
                .await
                .unwrap(),
            "[{name}] 内容没变：写入"
        );
        assert_eq!(vec_of(b.as_ref(), &m.id).await, vec![0.9, 0.1], "[{name}]");
        assert!(
            b.stale_vector_ids(100).await.unwrap().is_empty(),
            "[{name}] 带哈希的写入不掉队"
        );

        // 读后标题变了
        let renamed = b
            .update_memory(
                m.id.as_str(),
                &titled(Some("标题乙"), "正文甲"),
                "human:hjx",
                "edit",
            )
            .await
            .unwrap();
        assert!(
            !b.upsert_vector_if_content(&m.id, 2, &[0.8, 0.2], m.title.as_deref(), &m.body)
                .await
                .unwrap(),
            "[{name}] 读后标题变了：不写"
        );
        assert_eq!(
            vec_of(b.as_ref(), &m.id).await,
            vec![0.9, 0.1],
            "[{name}] 原向量不动"
        );
        assert_eq!(
            b.stale_vector_ids(100).await.unwrap(),
            vec![m.id.clone()],
            "[{name}] 向量还停在旧内容上：进掉队扫描"
        );

        // 读后正文变了
        let current = rebody(b.as_ref(), &renamed, "正文乙").await;
        assert!(
            !b.upsert_vector_if_content(
                &m.id,
                2,
                &[0.7, 0.3],
                renamed.title.as_deref(),
                &renamed.body
            )
            .await
            .unwrap(),
            "[{name}] 读后正文变了：不写"
        );

        // 行已不在
        assert!(
            !b.upsert_vector_if_content("no-such-memory", 2, &[0.1, 0.2], None, "x")
                .await
                .unwrap(),
            "[{name}] 行已不在：不写"
        );
        assert!(
            !b.get_all_vectors()
                .await
                .unwrap()
                .iter()
                .any(|(id, ..)| id == "no-such-memory"),
            "[{name}] 不留孤儿向量"
        );

        // 维度守卫照旧
        assert!(
            b.upsert_vector_if_content(
                &current.id,
                2,
                &[0.1],
                current.title.as_deref(),
                &current.body
            )
            .await
            .is_err(),
            "[{name}] dim 与 vec 长度不符应拒绝"
        );
    }
}

/// 掉队扫描只列「带哈希、且哈希对不上当前内容」的行：内容没变的、没有哈希的（存量行、
/// 无条件写种出的行）都不在结果里；标题为 NULL 的带哈希行照判；`limit` 截断、id 升序。
/// 无条件写清哈希——同一行先带哈希写、再无条件写，之后内容再变也不算掉队。
#[tokio::test]
async fn stale_scan_lists_only_hashed_rows_whose_content_moved_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 哈希对得上：不在结果里
        let fresh = b.add_memory(&titled(Some("标题甲"), "没变")).await.unwrap();
        assert!(
            b.upsert_vector_if_content(
                &fresh.id,
                2,
                &[0.9, 0.1],
                fresh.title.as_deref(),
                &fresh.body
            )
            .await
            .unwrap()
        );
        // 带哈希、之后正文变了：在结果里
        let stale = b
            .add_memory(&titled(Some("标题乙"), "旧正文"))
            .await
            .unwrap();
        assert!(
            b.upsert_vector_if_content(
                &stale.id,
                2,
                &[0.8, 0.2],
                stale.title.as_deref(),
                &stale.body
            )
            .await
            .unwrap()
        );
        let stale = rebody(b.as_ref(), &stale, "新正文").await;
        // 标题为 NULL 的带哈希行、之后正文变了：同样在结果里（NULL 标题当空串参与哈希）
        let untitled = b
            .add_memory(&titled(None, "没有标题的旧正文"))
            .await
            .unwrap();
        assert!(
            b.upsert_vector_if_content(
                &untitled.id,
                2,
                &[0.4, 0.6],
                untitled.title.as_deref(),
                &untitled.body
            )
            .await
            .unwrap()
        );
        let untitled = rebody(b.as_ref(), &untitled, "没有标题的新正文").await;
        // 没有哈希（无条件写）：不在结果里
        let plain = b
            .add_memory(&titled(Some("标题丙"), "无条件写"))
            .await
            .unwrap();
        b.upsert_vector(&plain.id, 2, &[0.7, 0.3]).await.unwrap();
        assert_eq!(
            b.stale_vector_ids(100).await.unwrap(),
            vec![stale.id.clone(), untitled.id.clone()],
            "[{name}] 只有带哈希且内容变了的行（id 升序）"
        );
        assert_eq!(
            b.stale_vector_ids(1).await.unwrap(),
            vec![stale.id.clone()],
            "[{name}] limit 截断"
        );
        assert!(
            b.stale_vector_ids(0).await.unwrap().is_empty(),
            "[{name}] limit = 0"
        );
        assert_eq!(
            b.stale_vector_ids(usize::MAX).await.unwrap(),
            vec![stale.id.clone(), untitled.id.clone()],
            "[{name}] limit = usize::MAX：不设上限"
        );
        assert_eq!(
            b.stale_vector_ids(usize::MAX).await.unwrap(),
            vec![stale.id.clone(), untitled.id.clone()],
            "[{name}] limit = usize::MAX：不设上限"
        );

        // 无条件写清哈希：同一行先带哈希写、再无条件写 → 自此来历不明，内容再变也不算掉队
        assert!(
            b.upsert_vector_if_content(
                &stale.id,
                2,
                &[0.6, 0.4],
                stale.title.as_deref(),
                &stale.body
            )
            .await
            .unwrap(),
            "[{name}] 当前内容：写入"
        );
        b.upsert_vector(&stale.id, 2, &[0.5, 0.5]).await.unwrap();
        rebody(b.as_ref(), &stale, "无条件写之后又改的正文").await;
        assert_eq!(
            b.stale_vector_ids(100).await.unwrap(),
            vec![untitled.id.clone()],
            "[{name}] 无条件写过的那一行来历不明、内容再变也不算掉队；没重算的那一行掉队的还在"
        );
        assert_eq!(
            vec_of(b.as_ref(), &stale.id).await,
            vec![0.5, 0.5],
            "[{name}] 无条件写种下的向量没被动"
        );
    }
}

/// 两侧哈希算式一致：标题带制表符 / 换行 / 中文 / 引号 / 反斜杠、标题为空或 NULL、
/// 正文带 emoji 的行，带哈希写入后不被判为掉队（PG 臂的哈希在 SQL 里镜像同一算式）。
#[tokio::test]
async fn content_hash_agrees_between_rust_and_the_pg_sql_mirror_across_backends() {
    let h = harness().await;
    let cases: Vec<(Option<&str>, &str)> = vec![
        (Some("带\t制表符"), "正文\t带\t制表符"),
        (Some("带\n换行"), "正文\n第二行"),
        (
            Some("中文标题：双引号\"与反斜杠\\"),
            "正文 '单引号' \"双引号\" 反斜杠 \\ 结尾",
        ),
        (Some(""), "空串标题"),
        (None, "NULL 标题"),
        (Some("emoji"), "正文带 emoji 🦀 与 🧠"),
        (Some("a\n\nb"), "c"),
        (Some("a"), "b\n\nc"),
    ];
    for (name, b) in &h.cases {
        for (title, body) in &cases {
            let m = b.add_memory(&titled(*title, body)).await.unwrap();
            assert!(
                b.upsert_vector_if_content(&m.id, 2, &[0.9, 0.1], m.title.as_deref(), &m.body)
                    .await
                    .unwrap(),
                "[{name}] {title:?} / {body:?}"
            );
            assert!(
                b.stale_vector_ids(100).await.unwrap().is_empty(),
                "[{name}] {title:?} / {body:?}：带哈希的写入不该被判掉队"
            );
        }
    }
}
