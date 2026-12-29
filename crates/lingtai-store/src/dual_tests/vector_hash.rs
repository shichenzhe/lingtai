//! 向量内容哈希的双后端等价用例：带哈希的条件写、掉队扫描、无条件写清哈希、
//! 两侧哈希算式一致。设计见 docs/specs/2026-12-23-vector-content-hash.md §二。
//! 哈希带嵌入模型指纹之后：带指纹的行换了模型即掉队、存量行（旧算法）不因指纹掉队，
//! 两种形态两后端逐字节一致。

use super::harness::*;
use crate::backend::{StoreBackend, VectorDimMismatch, content_hash, content_hash_for};
use crate::test_support::{set_vector_hash_raw, vector_hash_raw};
use lingtai_types::model::{Memory, NewMemory};

/// 测试用的两个嵌入模型指纹（地址 + 模型；换了地址 = 换了模型）。
const FP_A: &str = "http://127.0.0.1:11434/v1|bge-m3";
const FP_B: &str = "http://127.0.0.1:11435/v1|bge-m3";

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
            b.upsert_vector_if_content(&m.id, 2, &[0.9, 0.1], m.title.as_deref(), &m.body, FP_A)
                .await
                .unwrap(),
            "[{name}] 内容没变：写入"
        );
        assert_eq!(vec_of(b.as_ref(), &m.id).await, vec![0.9, 0.1], "[{name}]");
        assert!(
            b.stale_vector_ids(100, FP_A).await.unwrap().is_empty(),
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
            !b.upsert_vector_if_content(&m.id, 2, &[0.8, 0.2], m.title.as_deref(), &m.body, FP_A)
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
            b.stale_vector_ids(100, FP_A).await.unwrap(),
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
                &renamed.body,
                FP_A
            )
            .await
            .unwrap(),
            "[{name}] 读后正文变了：不写"
        );

        // 行已不在
        assert!(
            !b.upsert_vector_if_content("no-such-memory", 2, &[0.1, 0.2], None, "x", FP_A)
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

        // 维度守卫照旧：dim 与 vec 长度不符仍是普通错误
        assert!(
            b.upsert_vector_if_content(
                &current.id,
                2,
                &[0.1],
                current.title.as_deref(),
                &current.body,
                FP_A
            )
            .await
            .is_err(),
            "[{name}] dim 与 vec 长度不符应拒绝"
        );
        let err = b
            .upsert_vector_if_content(
                &current.id,
                2,
                &[0.1],
                current.title.as_deref(),
                &current.body,
                FP_A,
            )
            .await
            .unwrap_err();
        assert!(
            err.downcast_ref::<VectorDimMismatch>().is_none(),
            "[{name}] 「dim 与 vec 长度不符」不是类型化的维度错：{err:#}"
        );
        // 与库内固定维度不符：两个写入口都答类型化的 VectorDimMismatch（回填据此短路）
        for unconditional in [false, true] {
            let err = if unconditional {
                b.upsert_vector(&current.id, 3, &[0.1, 0.2, 0.3])
                    .await
                    .unwrap_err()
            } else {
                b.upsert_vector_if_content(
                    &current.id,
                    3,
                    &[0.1, 0.2, 0.3],
                    current.title.as_deref(),
                    &current.body,
                    FP_A,
                )
                .await
                .unwrap_err()
            };
            let typed = err.downcast_ref::<VectorDimMismatch>().unwrap_or_else(|| {
                panic!("[{name}] 应能 downcast 回 VectorDimMismatch（unconditional = {unconditional}）：{err:#}")
            });
            assert_eq!(
                (typed.dim, typed.store_dims),
                (3, 2),
                "[{name}] 带回写入维度与库内维度"
            );
            assert_eq!(
                err.to_string(),
                "vector dim 3 != store dims 2 (dims fixed at open)",
                "[{name}] Display 带两个维度"
            );
        }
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
                &fresh.body,
                FP_A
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
                &stale.body,
                FP_A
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
                &untitled.body,
                FP_A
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
        // 预期按 id 排好：同一毫秒里生成的两枚 ULID 没有先后保证，创建序不等于 id 序
        let mut stale_pair = vec![stale.id.clone(), untitled.id.clone()];
        stale_pair.sort();
        assert_eq!(
            b.stale_vector_ids(100, FP_A).await.unwrap(),
            stale_pair,
            "[{name}] 只有带哈希且内容变了的行（id 升序）"
        );
        assert_eq!(
            b.stale_vector_ids(1, FP_A).await.unwrap(),
            stale_pair[..1].to_vec(),
            "[{name}] limit 截断"
        );
        assert!(
            b.stale_vector_ids(0, FP_A).await.unwrap().is_empty(),
            "[{name}] limit = 0"
        );
        assert_eq!(
            b.stale_vector_ids(usize::MAX, FP_A).await.unwrap(),
            stale_pair,
            "[{name}] limit = usize::MAX：不设上限"
        );

        // 无条件写清哈希：同一行先带哈希写、再无条件写 → 自此来历不明，内容再变也不算掉队
        assert!(
            b.upsert_vector_if_content(
                &stale.id,
                2,
                &[0.6, 0.4],
                stale.title.as_deref(),
                &stale.body,
                FP_A
            )
            .await
            .unwrap(),
            "[{name}] 当前内容：写入"
        );
        b.upsert_vector(&stale.id, 2, &[0.5, 0.5]).await.unwrap();
        rebody(b.as_ref(), &stale, "无条件写之后又改的正文").await;
        assert_eq!(
            b.stale_vector_ids(100, FP_A).await.unwrap(),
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
/// 正文带 emoji 的行，带哈希写入后不被判为掉队（PG 臂的哈希在 SQL 里镜像同一算式）——
/// 带指纹形态与存量形态各比一遍：用写入的指纹扫不掉队（指纹形态的 SQL 镜像逐字节一致），
/// 用另一个指纹扫全部掉队（存量形态的 SQL 镜像与带指纹的哈希互不相同，不多不少）。
/// 同一组案例再造成**存量行**（哈希列直改成只认内容的旧算式值）：现行指纹与另一个指纹
/// 下都不掉队（掉队扫描 SQL 的第二个 `<>`——存量候选——对 NULL 标题 / 特殊字符逐字节
/// 一致）；改其中一行（NULL 标题那一组）的正文后任一指纹下都掉队、其余行不动。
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
        let mut ids = Vec::new();
        for (title, body) in &cases {
            let m = b.add_memory(&titled(*title, body)).await.unwrap();
            assert!(
                b.upsert_vector_if_content(
                    &m.id,
                    2,
                    &[0.9, 0.1],
                    m.title.as_deref(),
                    &m.body,
                    FP_A
                )
                .await
                .unwrap(),
                "[{name}] {title:?} / {body:?}"
            );
            ids.push(m.id.clone());
        }
        assert!(
            b.stale_vector_ids(100, FP_A).await.unwrap().is_empty(),
            "[{name}] 用写入的指纹扫：带指纹的哈希两后端逐字节一致，没有一行被判掉队"
        );
        let mut by_other = b.stale_vector_ids(100, FP_B).await.unwrap();
        by_other.sort();
        let mut want = ids.clone();
        want.sort();
        assert_eq!(
            by_other, want,
            "[{name}] 用另一个指纹扫：全部掉队（带指纹的哈希不等于任何一行的存量形态哈希）"
        );

        // 同一组案例的存量形态：种出向量行后把哈希列直改成旧算式的值（升级前写入的样子）
        let mut legacy = Vec::new();
        for (title, body) in &cases {
            let m = b.add_memory(&titled(*title, body)).await.unwrap();
            b.upsert_vector_if_content(&m.id, 2, &[0.8, 0.2], m.title.as_deref(), &m.body, FP_A)
                .await
                .unwrap();
            set_vector_hash_raw(b, h._dir.path(), &m.id, &content_hash(*title, body)).await;
            assert_eq!(
                vector_hash_raw(b, h._dir.path(), &m.id).await.as_deref(),
                Some(content_hash(*title, body).as_str()),
                "[{name}] 夹具前提：{title:?} 的哈希列已是旧算法的值"
            );
            legacy.push(m);
        }
        assert!(
            b.stale_vector_ids(100, FP_A).await.unwrap().is_empty(),
            "[{name}] 存量形态用现行指纹扫：八行都不掉队（第二个候选逐字节一致）"
        );
        assert_eq!(
            b.stale_vector_ids(100, FP_B).await.unwrap(),
            want,
            "[{name}] 存量形态用另一个指纹扫：只有带指纹的八行掉队，存量行不因指纹掉队"
        );
        // 改 NULL 标题那一组的正文：哈希只认内容 → 任一指纹下都掉队，其余行不动
        let moved = rebody(
            b.as_ref(),
            &legacy[4],
            "NULL 标题的存量行：改过的正文 🦀 \"引号\" \\",
        )
        .await;
        assert_eq!(
            b.stale_vector_ids(100, FP_A).await.unwrap(),
            vec![moved.id.clone()],
            "[{name}] 存量行内容变了：现行指纹下掉队，其余不动"
        );
        let mut want_b = want.clone();
        want_b.push(moved.id.clone());
        want_b.sort();
        assert_eq!(
            b.stale_vector_ids(100, FP_B).await.unwrap(),
            want_b,
            "[{name}] 存量行内容变了：另一个指纹下也掉队（带指纹的八行照旧）"
        );
    }
}

/// 带指纹的行换了模型即掉队：用指纹 A 写的行，用 A 扫不掉队、用 B 扫掉队；用 B 重写后
/// 反过来。写路径记下的恰是 `content_hash_for(指纹, 标题, 正文)`（两后端逐字节相同，定值
/// 由 python hashlib 独立算出）。哈希列为空的行（无条件写）在任一指纹下都不算掉队。
#[tokio::test]
async fn a_fingerprinted_row_goes_stale_when_the_model_changes_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b
            .add_memory(&titled(Some("标题甲"), "正文甲"))
            .await
            .unwrap();
        assert!(
            b.upsert_vector_if_content(&m.id, 2, &[0.9, 0.1], m.title.as_deref(), &m.body, FP_A)
                .await
                .unwrap(),
            "[{name}] 用 A 写入"
        );
        let stored = vector_hash_raw(b, h._dir.path(), &m.id).await;
        assert_eq!(
            stored.as_deref(),
            Some(content_hash_for(FP_A, Some("标题甲"), "正文甲").as_str()),
            "[{name}] 哈希列 = 带指纹的算式（两后端逐字节相同）"
        );
        assert_eq!(
            stored.as_deref(),
            Some("ab227fa4583d470074007c463f5fa333013957d86b239854466584655d212180"),
            "[{name}] 定值（python hashlib 独立算出）"
        );
        assert_ne!(
            stored.as_deref(),
            Some(content_hash(Some("标题甲"), "正文甲").as_str()),
            "[{name}] 与存量形态的哈希不同"
        );
        assert!(
            b.stale_vector_ids(100, FP_A).await.unwrap().is_empty(),
            "[{name}] 用 A 扫：不掉队"
        );
        assert_eq!(
            b.stale_vector_ids(100, FP_B).await.unwrap(),
            vec![m.id.clone()],
            "[{name}] 用 B 扫：掉队——换模型即自愈"
        );
        // 用 B 重写：B 扫不掉队、A 扫掉队
        assert!(
            b.upsert_vector_if_content(&m.id, 2, &[0.8, 0.2], m.title.as_deref(), &m.body, FP_B)
                .await
                .unwrap()
        );
        assert_eq!(
            vector_hash_raw(b, h._dir.path(), &m.id).await.as_deref(),
            Some(content_hash_for(FP_B, Some("标题甲"), "正文甲").as_str()),
            "[{name}] 重写后哈希列换成带 B 的算式"
        );
        assert!(
            b.stale_vector_ids(100, FP_B).await.unwrap().is_empty(),
            "[{name}] 用 B 扫：不掉队"
        );
        assert_eq!(
            b.stale_vector_ids(100, FP_A).await.unwrap(),
            vec![m.id.clone()],
            "[{name}] 用 A 扫：掉队"
        );
        // 哈希列为空（无条件写）：任一指纹下都不算掉队——存量语义不变
        b.upsert_vector(&m.id, 2, &[0.5, 0.5]).await.unwrap();
        assert_eq!(
            vector_hash_raw(b, h._dir.path(), &m.id).await,
            None,
            "[{name}] 无条件写清掉哈希"
        );
        for fp in [FP_A, FP_B] {
            assert!(
                b.stale_vector_ids(100, fp).await.unwrap().is_empty(),
                "[{name}] 没有哈希的行在 {fp} 下不算掉队"
            );
        }
    }
}

/// 存量行（升级前写入的旧算法哈希，测试里直改哈希列造出）不因指纹掉队：用 A 扫、用 B 扫
/// 都不掉队——它记的哈希只认内容；内容变了照样掉队（任一指纹下）。
#[tokio::test]
async fn a_legacy_hash_row_is_not_stale_by_fingerprint_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b
            .add_memory(&titled(Some("标题乙"), "存量正文"))
            .await
            .unwrap();
        assert!(
            b.upsert_vector_if_content(&m.id, 2, &[0.9, 0.1], m.title.as_deref(), &m.body, FP_A)
                .await
                .unwrap(),
            "[{name}] 先种出向量行"
        );
        let legacy = content_hash(m.title.as_deref(), &m.body);
        set_vector_hash_raw(b, h._dir.path(), &m.id, &legacy).await;
        assert_eq!(
            vector_hash_raw(b, h._dir.path(), &m.id).await.as_deref(),
            Some(legacy.as_str()),
            "[{name}] 夹具前提：哈希列已是旧算法的值"
        );
        for fp in [FP_A, FP_B] {
            assert!(
                b.stale_vector_ids(100, fp).await.unwrap().is_empty(),
                "[{name}] 存量行在 {fp} 下不因指纹掉队"
            );
        }
        // 内容变了照样掉队
        let m = rebody(b.as_ref(), &m, "存量行的新正文").await;
        for fp in [FP_A, FP_B] {
            assert_eq!(
                b.stale_vector_ids(100, fp).await.unwrap(),
                vec![m.id.clone()],
                "[{name}] 存量行内容变了：在 {fp} 下照样掉队"
            );
        }
    }
}
