//! 业务发生时间（`occurred_at`）双后端等价用例：插入三态、更新保留/设值、
//! 库内缺值行的读出回落、版本快照第 13 键与回滚。

use super::harness::*;
use crate::backend::{KnnFilter, MemoryOrder, StoreBackend, TimeRange};
use lingtai_types::model::{CoreError, MemoryStatus};

const EARLY: &str = "2024-03-12T01:00:00.000000000Z";
const LATER: &str = "2025-05-06T07:08:09.000000000Z";

/// 旁路钉值（store 空闲、无锁竞争）：sqlite 案旁路连接直写 RFC3339 串，
/// pg 案第二连接绑 timestamptz；`occurred = None` = 置 NULL（缺值行）。
async fn pin_times(
    b: &std::sync::Arc<dyn StoreBackend>,
    dir: &std::path::Path,
    id: &str,
    created: &str,
    occurred: Option<&str>,
) {
    let parse = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .with_timezone(&chrono::Utc)
    };
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "UPDATE memories SET created_at = ?1, occurred_at = ?2 WHERE id = ?3",
                rusqlite::params![created, occurred, id],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query("UPDATE memories SET created_at = $1, occurred_at = $2 WHERE id = $3")
                .bind(parse(created))
                .bind(occurred.map(parse))
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 库内 `occurred_at` 原值（区分「列被置值」与「读出回落」）。
async fn raw_occurred(
    b: &std::sync::Arc<dyn StoreBackend>,
    dir: &std::path::Path,
    id: &str,
) -> Option<String> {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.query_row(
                "SELECT occurred_at FROM memories WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap()
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
                "SELECT occurred_at FROM memories WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
            .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 把某版本的快照 JSON 改写成给定原文（两后端同表同列）。
async fn overwrite_snapshot(
    b: &std::sync::Arc<dyn StoreBackend>,
    dir: &std::path::Path,
    id: &str,
    version_no: i64,
    snapshot: &str,
) {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "UPDATE memory_versions SET snapshot = ?1 WHERE memory_id = ?2 AND version_no = ?3",
                rusqlite::params![snapshot, id, version_no],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(
                "UPDATE memory_versions SET snapshot = $1 WHERE memory_id = $2 AND version_no = $3",
            )
            .bind(snapshot)
            .bind(id)
            .bind(version_no)
            .execute(&pool)
            .await
            .unwrap();
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 插入两态：显式设值落归一串；缺省取创建时刻（与 created_at 同值）。
#[tokio::test]
async fn occurred_at_insert_default_and_explicit() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut explicit = nm("带业务发生时间的记忆正文");
        explicit.occurred_at = Some(EARLY.into());
        let m = b.add_memory(&explicit).await.unwrap();
        assert_eq!(m.occurred_at, EARLY, "[{name}] 显式设值落库读回");
        let got = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(got.occurred_at, EARLY, "[{name}] 重读一致");

        let d = b.add_memory(&nm("缺省发生时间的记忆正文")).await.unwrap();
        assert_eq!(
            d.occurred_at, d.created_at,
            "[{name}] 缺省 = 创建时刻（读出面与 created_at 逐字同值）"
        );
    }
}

/// 读出回落：库内 `occurred_at` 为 NULL 的行（旧备份还原 / data-only 拷贝
/// 形态）读出回落 created_at。独立成一条——同一条用例里排在后面的断言
/// 观察不到自己的先红。
#[tokio::test]
async fn occurred_at_null_row_reads_back_created_at() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let d = b.add_memory(&nm("库内缺值的记忆正文")).await.unwrap();
        pin_times(b, h._dir.path(), &d.id, &d.created_at, None).await;
        // 钉值生效守卫：置 NULL 没落下去的话，下面这条断言会空转通过
        assert!(
            raw_occurred(b, h._dir.path(), &d.id).await.is_none(),
            "[{name}] 钉值生效：列已是 NULL"
        );
        let got = b.get_memory_quiet(&d.id).await.unwrap().unwrap();
        assert_eq!(
            got.occurred_at, got.created_at,
            "[{name}] NULL 行读出回落 created_at"
        );
    }
}

/// 更新语义：`None` = 保留库内现值（缺值行保持 NULL，不把回落值钉进
/// 列）；`Some` = 设值；设值后再传 `None` 仍保留。
#[tokio::test]
async fn occurred_at_update_none_keeps_some_sets() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("更新语义起点正文")).await.unwrap();
        let u = b
            .update_memory(&m.id, &nm("第一次改写后的正文"), "human:hjx", "edit")
            .await
            .unwrap();
        assert_eq!(u.occurred_at, m.created_at, "[{name}] None 保留缺省值");
        assert!(
            raw_occurred(b, h._dir.path(), &m.id).await.is_some(),
            "[{name}] 缺省行落的是创建时刻而非 NULL"
        );

        let mut set = nm("第二次改写后的正文");
        set.occurred_at = Some(LATER.into());
        let u = b
            .update_memory(&m.id, &set, "human:hjx", "edit")
            .await
            .unwrap();
        assert_eq!(u.occurred_at, LATER, "[{name}] Some 设值");

        let u = b
            .update_memory(&m.id, &nm("第三次改写后的正文"), "human:hjx", "edit")
            .await
            .unwrap();
        assert_eq!(u.occurred_at, LATER, "[{name}] 设值后 None 保留显式值");

        // 缺值行：None 更新不得把回落值钉进列
        let n = b.add_memory(&nm("缺值行的更新正文")).await.unwrap();
        pin_times(
            b,
            h._dir.path(),
            &n.id,
            "2025-06-15T00:00:00.000000000Z",
            None,
        )
        .await;
        let u = b
            .update_memory(&n.id, &nm("缺值行改写后的正文"), "human:hjx", "edit")
            .await
            .unwrap();
        assert_eq!(
            u.occurred_at, "2025-06-15T00:00:00.000000000Z",
            "[{name}] 读出回落"
        );
        assert!(
            raw_occurred(b, h._dir.path(), &n.id).await.is_none(),
            "[{name}] 缺值行经 None 更新后仍是 NULL"
        );
    }
}

/// 版本快照第 13 键与回滚：快照携 occurred_at；as-of 取快照值；回滚按
/// 快照还原；旧 12 键快照缺键 → as-of 回落快照 created_at、回滚保留现值。
#[tokio::test]
async fn occurred_at_snapshot_rollback_and_as_of() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut v1 = nm("第一版正文：带发生时间");
        v1.occurred_at = Some(EARLY.into());
        let m = b.add_memory(&v1).await.unwrap();
        let mut v2 = nm("第二版正文：发生时间改晚");
        v2.occurred_at = Some(LATER.into());
        let m2 = b
            .update_memory(&m.id, &v2, "human:hjx", "edit")
            .await
            .unwrap();
        assert_eq!(m2.occurred_at, LATER, "[{name}] 更新设值");

        let vers = b.list_versions(&m.id).await.unwrap();
        assert_eq!(vers.len(), 1, "[{name}] 一次更新一条快照");
        let snap: serde_json::Value = serde_json::from_str(&vers[0].4).unwrap();
        let obj = snap.as_object().unwrap();
        assert_eq!(obj.len(), 14, "[{name}] 快照 14 键：{obj:?}");
        assert_eq!(snap["occurred_at"], EARLY, "[{name}] 快照携发生时间键");

        // as-of：T 早于 at(v1) → v1 初态，occurred_at 取自快照
        let at1 = chrono::DateTime::parse_from_rfc3339(&vers[0].3)
            .unwrap()
            .with_timezone(&chrono::Utc);
        let t = (at1 - chrono::TimeDelta::milliseconds(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let (got, vn) = b.get_memory_as_of(&m.id, &t).await.unwrap().unwrap();
        assert_eq!(vn, Some(1), "[{name}] T < at(v1) → v1 初态");
        assert_eq!(got.occurred_at, EARLY, "[{name}] as-of 取快照里的发生时间");
        assert_eq!(got.body, m.body);

        // 回滚到 v1：发生时间随内容字段还原
        let restored = b
            .rollback_memory(&m.id, 1, "human:hjx", None)
            .await
            .unwrap();
        assert_eq!(
            restored.memory.occurred_at, EARLY,
            "[{name}] 回滚还原发生时间"
        );
        assert_eq!(restored.memory.body, m.body);

        // 旧 12 键快照（列落地前写入的版本链行）：as-of 回落快照 created_at
        let mut legacy = obj.clone();
        legacy.remove("occurred_at");
        overwrite_snapshot(
            b,
            h._dir.path(),
            &m.id,
            1,
            &serde_json::to_string(&legacy).unwrap(),
        )
        .await;
        let (got, vn) = b.get_memory_as_of(&m.id, &t).await.unwrap().unwrap();
        assert_eq!(vn, Some(1));
        assert_eq!(
            got.occurred_at, got.created_at,
            "[{name}] 缺键回落快照 created_at"
        );

        // 缺键快照回滚：内容照还原、发生时间保留现值
        let mut v3 = nm("第三版正文：回滚前的现值");
        v3.occurred_at = Some("2026-01-02T03:04:05.000000000Z".into());
        let m3 = b
            .update_memory(&m.id, &v3, "human:hjx", "edit")
            .await
            .unwrap();
        let restored = b
            .rollback_memory(&m.id, 1, "human:hjx", None)
            .await
            .unwrap();
        assert_eq!(
            restored.memory.body, m.body,
            "[{name}] 内容字段仍按快照还原"
        );
        assert_eq!(
            restored.memory.occurred_at, m3.occurred_at,
            "[{name}] 缺键快照回滚保留现值"
        );
    }
}

/// 提案行继承目标的发生时间（R-J-13）：edit 与 deprecate 两类提案讲的是
/// 目标那件事——目标是显式设值行时，提案读回同一个值而不是提案的创建时刻。
#[tokio::test]
async fn proposal_rows_inherit_target_occurred_at() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut target = nm("提案目标的原始正文，讲的是去年三月那件事");
        target.status = lingtai_types::model::MemoryStatus::Active;
        target.occurred_at = Some(EARLY.into());
        let t = b.add_memory(&target).await.unwrap();
        let e = b
            .propose_memory_edit(&t.id, &patch_of("编辑提案的替换正文，至少十个字符"))
            .await
            .unwrap();
        assert_eq!(e.occurred_at, EARLY, "[{name}] edit 提案继承目标");
        assert_ne!(
            e.occurred_at, e.created_at,
            "[{name}] 不是提案自己的创建时刻"
        );

        // 单开提案互斥：deprecate 换一个目标
        let t2 = b.add_memory(&target).await.unwrap();
        let d = b
            .propose_memory_deprecation(&t2.id, "弃用理由：这件事已经不成立了")
            .await
            .unwrap();
        assert_eq!(d.occurred_at, EARLY, "[{name}] deprecate 提案继承目标");
    }
}

/// 时间过滤换轴：since / until 作用在发生时间上（缺值行回落 created_at）
/// ——列表下推与 knn_ranged 两条路同判。三行：显式早发生（创建在今日）、
/// 缺省（发生 = 创建 = 今日）、库内缺值行（created_at 钉在 2025-06-15）。
#[tokio::test]
async fn occurred_at_time_filter_axis_list_and_knn() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut early = nm("时间轴早发生条目的正文内容");
        early.status = MemoryStatus::Active;
        early.occurred_at = Some("2024-03-01T00:00:00.000000000Z".into());
        let early = b.add_memory(&early).await.unwrap();
        b.upsert_vector(&early.id, 2, &[0.9, 0.2]).await.unwrap();

        let mut fresh = nm("时间轴今日发生条目的正文内容");
        fresh.status = MemoryStatus::Active;
        let fresh = b.add_memory(&fresh).await.unwrap();
        b.upsert_vector(&fresh.id, 2, &[0.8, 0.3]).await.unwrap();

        let mut legacy = nm("时间轴缺值条目的正文内容");
        legacy.status = MemoryStatus::Active;
        let legacy = b.add_memory(&legacy).await.unwrap();
        b.upsert_vector(&legacy.id, 2, &[0.7, 0.4]).await.unwrap();
        pin_times(
            b,
            h._dir.path(),
            &legacy.id,
            "2025-06-15T00:00:00.000000000Z",
            None,
        )
        .await;

        let now = chrono::Utc::now();
        let fmt = |t: chrono::DateTime<chrono::Utc>| {
            t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        let window = |since: String, until: String| {
            TimeRange::parse_opt(Some(since.as_str()), Some(until.as_str()))
                .unwrap()
                .unwrap()
        };
        let cases: [(&str, Option<TimeRange>, Vec<&str>); 4] = [
            (
                "① 发生时间在 2024-03（创建在今日）",
                Some(window(
                    "2024-03-01T00:00:00Z".into(),
                    "2024-03-01T23:59:59Z".into(),
                )),
                vec![early.id.as_str()],
            ),
            (
                "② 缺值行按 created_at 命中",
                Some(window(
                    "2025-06-15T00:00:00Z".into(),
                    "2025-06-15T23:59:59Z".into(),
                )),
                vec![legacy.id.as_str()],
            ),
            (
                "③ 今日窗只剩缺省行",
                Some(window(
                    fmt(now - chrono::TimeDelta::hours(1)),
                    fmt(now + chrono::TimeDelta::hours(1)),
                )),
                vec![fresh.id.as_str()],
            ),
            (
                "④ 无区间零漂移",
                None,
                vec![early.id.as_str(), fresh.id.as_str(), legacy.id.as_str()],
            ),
        ];
        for (label, range, want) in &cases {
            let mut got: Vec<String> = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    range.as_ref(),
                    false,
                    None,
                    MemoryOrder::ModifiedAtDesc,
                    10,
                    0,
                )
                .await
                .unwrap()
                .into_iter()
                .map(|m| m.id)
                .collect();
            got.sort();
            let mut want_sorted = want.clone();
            want_sorted.sort();
            assert_eq!(got, want_sorted, "[{name}] 列表下推：{label}");

            let hits = b
                .knn_ranged(&[0.9f32, 0.2], 3, &KnnFilter::visible(), range.as_ref())
                .await
                .unwrap();
            let mut got: Vec<String> = hits.into_iter().map(|(id, _)| id).collect();
            got.sort();
            assert_eq!(got, want_sorted, "[{name}] knn 时间谓词：{label}");
        }
    }
}

/// 批 J 挂账（R-J-23 第一处）：绕过门面直调 store 的坏串 fail-closed——
/// 两后端同报 `Invalid`（PG 旧为静默回落 now、sqlite 旧为原样落库）。
#[tokio::test]
async fn occurred_at_bad_input_fails_closed_both_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut bad = nm("坏发生时间串的记忆正文");
        bad.occurred_at = Some("not-a-date".into());
        let err = b.add_memory(&bad).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("occurred_at") && msg.contains("RFC3339"),
            "[{name}] 文案含键名与格式指引：{msg}"
        );
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "[{name}] 应 Invalid：{msg}"
        );
    }
}

/// 批 J 挂账（R-J-23 第二处）：亚 µs 输入跨后端钉到微秒——两后端
/// 落库读回逐字节同串（第 7 位小数被裁，不再随 PG timestamptz 精度漂移）。
#[tokio::test]
async fn occurred_at_submicrosecond_pinned_to_micros_both_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut sub = nm("亚微秒发生时间的记忆正文");
        sub.occurred_at = Some("2024-03-12T01:00:00.1234567Z".into());
        let m = b.add_memory(&sub).await.unwrap();
        assert_eq!(
            m.occurred_at, "2024-03-12T01:00:00.123456000Z",
            "[{name}] 第 7 位小数截到微秒（9 位定长串）"
        );
    }
}
