//! events 域双后端等价用例（append/list 族/latest 投影）。

use super::harness::*;
use lingtai_types::model::NewEvent;

/// `latest_event_payloads` dream 段回放双后端等价——同 kind 多条
/// 取最新（次序同 `list_recent_events`：at DESC, id ASC）；未落过的
/// kind → None；未请求的 kind 不出现；结果按输入序。
#[tokio::test]
async fn latest_event_payloads_latest_per_kind() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.append_event(&NewEvent {
            kind: "dream.encode".into(),
            actor: "dream".into(),
            payload: serde_json::json!({"memories_created": 1}),
        })
        .await
        .unwrap();
        // 隔 2ms 保证 at 严格递增（期望不依赖平手次序）
        std::thread::sleep(std::time::Duration::from_millis(2));
        b.append_event(&NewEvent {
            kind: "dream.encode".into(),
            actor: "dream".into(),
            payload: serde_json::json!({"memories_created": 2, "transcripts_scanned": 1}),
        })
        .await
        .unwrap();
        b.append_event(&NewEvent {
            kind: "dream.decay".into(),
            actor: "dream".into(),
            payload: serde_json::json!({"soft_decayed": 3, "hard_proposed": 0, "skipped_floor": 0}),
        })
        .await
        .unwrap();
        b.append_event(&NewEvent {
            kind: "hook".into(),
            actor: "claude-code".into(),
            payload: serde_json::json!({"x": 1}),
        })
        .await
        .unwrap();

        let kinds = vec![
            "dream.encode".to_string(),
            "dream.audit".to_string(),
            "dream.decay".to_string(),
        ];
        let out = b.latest_event_payloads(&kinds).await.unwrap();
        assert_eq!(
            out.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            vec!["dream.encode", "dream.audit", "dream.decay"],
            "[{name}] 结果按输入序"
        );
        assert_eq!(
            out[0].1,
            Some(serde_json::json!({"memories_created": 2, "transcripts_scanned": 1})),
            "[{name}] 同 kind 多条取最新"
        );
        assert_eq!(out[1].1, None, "[{name}] 未落过的 kind → None");
        assert_eq!(
            out[2].1,
            Some(serde_json::json!({"soft_decayed": 3, "hard_proposed": 0, "skipped_floor": 0})),
            "[{name}]"
        );
        // 未请求的 kind（hook）不出现
        assert!(
            out.iter().all(|(k, _)| k != "hook"),
            "[{name}] 未请求的 kind 不得混入"
        );
    }
}

/// `list_events_by_kind` 双后端等价——kind 过滤（异 kind 不串）、
/// 最近 N 条 `at DESC, id ASC` 倒序、limit 截断、payload 解码（sqlite
/// TEXT / PG JSONB 两落库形态同 JSON 值）、at 归一 RFC3339 UTC 串、
/// 无该 kind 空集。sqlite 侧另有同步单测（sqlite.rs events_list_by_kind_*）。
#[tokio::test]
async fn events_by_kind_filters_orders_and_decodes() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut ids = Vec::new();
        for i in 0..3 {
            ids.push(
                b.append_event(&NewEvent {
                    kind: "memories.approved".into(),
                    actor: "dream".into(),
                    payload: serde_json::json!({
                        "memory_id": format!("01mem{i}"),
                        "pipeline": "encode",
                        "reason": "auto: encode",
                    }),
                })
                .await
                .unwrap(),
            );
            b.append_event(&NewEvent {
                kind: "dream.encode".into(),
                actor: "dream".into(),
                payload: serde_json::json!({"n": i}),
            })
            .await
            .unwrap();
        }
        // limit 截断 + kind 过滤 + 最近在前（at DESC；隔 2ms 保证 at
        // 严格递增——期望不依赖平手次序，沿 latest_event_payloads 用例手法）
        std::thread::sleep(std::time::Duration::from_millis(2));
        let evs = b.list_events_by_kind("memories.approved", 2).await.unwrap();
        assert_eq!(evs.len(), 2, "[{name}] limit 截断");
        assert_eq!(evs[0].id, ids[2], "[{name}] 最新（后插入）在前");
        assert_eq!(evs[1].id, ids[1], "[{name}] 次新在二");
        for e in &evs {
            assert_eq!(e.kind, "memories.approved", "[{name}] kind 过滤");
            assert_eq!(e.actor, "dream", "[{name}] actor");
            assert_eq!(e.payload["pipeline"], "encode", "[{name}] payload 解码");
            assert_eq!(e.payload["reason"], "auto: encode", "[{name}]");
            assert!(e.at.ends_with('Z'), "[{name}] at 归一 RFC3339 UTC 串");
        }
        // 全量（limit 高于在场数）+ 无该 kind 空集
        let all = b
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert_eq!(all.len(), 3, "[{name}] dream.encode 的 3 条不串入");
        assert!(
            b.list_events_by_kind("no.such.kind", 5)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 无该 kind → 空集"
        );
    }
}

/// `list_dream_run_events` 双后端等价——`dream.` 前缀过滤
/// （异前缀 kind 不串）/ run_id 过滤（payload 键提取：sqlite
/// json_extract / PG `->>`，无键与非对象 payload 行只在无过滤面
/// 出现）/ `at DESC, id ASC` 倒序 / limit 截断 / 未知 run 空集。
#[tokio::test]
async fn dream_run_events_filter_order_limit_dual() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 语料（隔 2ms 保证 at 严格递增——期望不依赖平手次序）：
        // run-a 两条（先）→ legacy 无键一条 → run-b 一条（最新）；
        // 另一条非 dream kind 带 run-a（前缀过滤语料）
        let mk = |kind: &str, run: Option<&str>, marker: i64| {
            let mut payload = serde_json::json!({"marker": marker});
            if let Some(r) = run {
                payload["run_id"] = serde_json::json!(r);
            }
            NewEvent {
                kind: kind.into(),
                actor: "dream".into(),
                payload,
            }
        };
        let run_a = "01jdreamrunaaaaaaaaaaaaaaaa0";
        let run_b = "01jdreamrunbbbbbbbbbbbbbbbb0";
        for (kind, run, marker) in [
            ("dream.encode", Some(run_a), 1),
            ("dream.decay", Some(run_a), 2),
            ("dream.link", None, 3),
            ("dream.encode", Some(run_b), 4),
            ("memories.approved", Some(run_a), 5),
        ] {
            b.append_event(&mk(kind, run, marker)).await.unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let markers = |evs: &[crate::backend::Event]| {
            evs.iter()
                .map(|e| e.payload["marker"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        // 无过滤：只 dream.* 四条、倒序（marker 4..1），legacy 无键行在场
        let all = b.list_dream_run_events(None, 10).await.unwrap();
        assert_eq!(markers(&all), vec![4, 3, 2, 1], "[{name}] 前缀过滤 + 倒序");
        assert_eq!(all[0].kind, "dream.encode", "[{name}] 行带 kind");
        assert_eq!(all[0].actor, "dream", "[{name}] 行带 actor");
        assert!(all[0].at.ends_with('Z'), "[{name}] at 归一 RFC3339 UTC 串");
        // run 过滤：只 run-a 的两条（倒序），legacy / run-b / 异 kind 不串
        let a = b.list_dream_run_events(Some(run_a), 10).await.unwrap();
        assert_eq!(markers(&a), vec![2, 1], "[{name}] run_id 过滤");
        // 未知 run → 空集
        assert!(
            b.list_dream_run_events(Some("01jnosuchrun00000000000000"), 10)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 未知 run → 空集"
        );
        // limit 截断（取最新 1 条）
        let one = b.list_dream_run_events(None, 1).await.unwrap();
        assert_eq!(markers(&one), vec![4], "[{name}] limit 截断");
    }
}

#[tokio::test]
async fn events_append_and_list() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let id = b
            .append_event(&NewEvent {
                kind: "hook".into(),
                actor: "claude-code".into(),
                payload: serde_json::json!({"x": 1}),
            })
            .await
            .unwrap();
        assert_eq!(id.len(), 26, "[{name}]");
        let evs = b.list_recent_events(5).await.unwrap();
        assert_eq!(evs.len(), 1, "[{name}]");
        assert_eq!(evs[0].1, "hook", "[{name}]");
    }
}

// ---- 版本链 / 状态机 / 守卫 ----

/// 事件按日计数双后端等价（M113/R7-J）：今日窗内计数按 kind 分组
/// （approved 组 = memories.approved + conflicts.resolved **合并**在
/// 调用方按 kinds 列表完成——store 面只做 IN 分组）；`days` 窗口下
/// 界外事件不计；空 kinds 诚实空集（`IN ()` 不得拼非法 SQL）；day
/// 形态两后端同 `YYYY-MM-DD`（stats 面零日补齐的轴对齐前提）。
#[tokio::test]
async fn event_daily_counts_kind_day_grouping_equivalent() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let ev = |kind: &str| NewEvent {
            kind: kind.into(),
            actor: "human:hjx".into(),
            payload: serde_json::json!({"x": 1}),
        };
        for _ in 0..2 {
            b.append_event(&ev("memories.added")).await.unwrap();
        }
        b.append_event(&ev("memories.approved")).await.unwrap();
        b.append_event(&ev("conflicts.resolved")).await.unwrap();
        b.append_event(&ev("conflicts.opened")).await.unwrap();

        // 全 kind 面今日计数（宽窗 30 天覆盖跨日写点）
        let kinds = vec![
            "memories.added".to_string(),
            "memories.approved".to_string(),
            "conflicts.resolved".to_string(),
            "conflicts.opened".to_string(),
        ];
        let rows = b.event_daily_counts(&kinds, 30).await.unwrap();
        let sum_of = |kind: &str| -> u64 {
            rows.iter()
                .filter(|(k, _, _)| k == kind)
                .map(|(_, _, c)| *c)
                .sum()
        };
        assert_eq!(sum_of("memories.added"), 2, "[{name}] added 计 2");
        assert_eq!(sum_of("memories.approved"), 1, "[{name}] approved 计 1");
        assert_eq!(sum_of("conflicts.resolved"), 1, "[{name}] resolved 计 1");
        assert_eq!(sum_of("conflicts.opened"), 1, "[{name}] opened 计 1");
        // day 形态：每行日期 = YYYY-MM-DD 且全部落在今日
        let today = chrono::Utc::now().date_naive().to_string();
        for (_, d, _) in &rows {
            assert_eq!(d.len(), 10, "[{name}] day 形态 YYYY-MM-DD");
            assert_eq!(d, &today, "[{name}] 今日窗内全部落今日");
        }
        // 合并组调用（stats approved 组同款）：两 kind 一查，计数可分桶
        let merged = b
            .event_daily_counts(
                &[
                    "memories.approved".to_string(),
                    "conflicts.resolved".to_string(),
                ],
                30,
            )
            .await
            .unwrap();
        assert_eq!(
            merged.iter().map(|(_, _, c)| c).sum::<u64>(),
            2,
            "[{name}] 合并组总数 = 2（裁决两 kind）"
        );
        // days=0 窗口：窗界 = now，今日早些时刻写的事件是否入窗不承诺
        //（语义只锁「窗界外不计」）——空 kinds 诚实空集断言
        let empty = b.event_daily_counts(&[], 30).await.unwrap();
        assert!(empty.is_empty(), "[{name}] 空 kinds 诚实空集");
        // 未请求的 kind 不出现
        let only = b
            .event_daily_counts(&["memories.added".to_string()], 30)
            .await
            .unwrap();
        assert!(
            only.iter().all(|(k, _, _)| k == "memories.added"),
            "[{name}] 未请求 kind 不出现"
        );
    }
}

/// `prune_events` 双后端等价（spec 2026-12-08-events-retention）：窗口内
/// 留/窗外删（`at < before` 严格小于）、kind 隔离（白名单外 kind 不动）、
/// 返回删除数、无候选零删。cutoff 取读回的中间事件 `at`（隔 2ms 保证
/// at 严格递增——期望不依赖平手次序）。
#[tokio::test]
async fn prune_events_window_kind_isolation_equivalent() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let ev = |kind: &str| NewEvent {
            kind: kind.into(),
            actor: "human:hjx".into(),
            payload: serde_json::json!({"x": 1}),
        };
        // 语料：exposed×3（老→新）+ 白名单外 kind 一条（与中间 exposed
        // 同刻——kind 隔离不受 at 影响）
        b.append_event(&ev("memory.exposed")).await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let mid_id = b.append_event(&ev("memory.exposed")).await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let new_id = b.append_event(&ev("memory.exposed")).await.unwrap();
        let other_id = b.append_event(&ev("memories.approved")).await.unwrap();
        // cutoff = 中间事件 at（读回归一串——sqlite TEXT 字典序 / PG
        // TIMESTAMPTZ 解析 bind 两形态同语义）
        let mid_at = b
            .list_events_by_kind("memory.exposed", 10)
            .await
            .unwrap()
            .into_iter()
            .find(|e| e.id == mid_id)
            .unwrap()
            .at;
        // 无候选（cutoff = 最老行 at，严格小于不命中）→ 0 删
        let oldest_at = b
            .list_events_by_kind("memory.exposed", 10)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.at)
            .min()
            .unwrap();
        assert_eq!(
            b.prune_events("memory.exposed", &oldest_at).await.unwrap(),
            0,
            "[{name}] at < before 严格小于——最老行自身不删"
        );
        // 窗口清理：老于 cutoff 的 1 条删、中间/新留、异 kind 不动
        assert_eq!(
            b.prune_events("memory.exposed", &mid_at).await.unwrap(),
            1,
            "[{name}] 窗外恰 1 条"
        );
        let left = b.list_events_by_kind("memory.exposed", 10).await.unwrap();
        assert_eq!(left.len(), 2, "[{name}] 窗内 2 条留驻");
        assert!(left.iter().all(|e| e.id == mid_id || e.id == new_id));
        let other = b
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert_eq!(other.len(), 1, "[{name}] 白名单外 kind 不动");
        assert_eq!(other[0].id, other_id);
        // 远未来 cutoff：该 kind 全清（含恰等 mid_at 行——严格小于成立）
        assert_eq!(
            b.prune_events(
                "memory.exposed",
                &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
            )
            .await
            .unwrap(),
            2,
            "[{name}] 全窗清空"
        );
        assert!(
            b.list_events_by_kind("memory.exposed", 10)
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 清后空集"
        );
    }
}

/// 审计浏览窗口等价（R8-C/M115）：kinds 单值/多值/空（全 kind）、
/// actor 精确、at 区间闭开（[since, until)——since 含界 until 不含）、
/// offset 窗口位移、total 与窗口解耦、`at DESC, id ASC` 排序——双后端
/// 逐臂同读数。播种沿 time_range_strict 手法：append_event 播 6 行后
/// 原生 SQL 把 at 钉到同一定值序列（同数据同参数同结果集的严格等价
/// 形态；显式 at 非库内 now，无需行间 sleep）。
#[tokio::test]
async fn events_filtered_audit_window_equivalent() {
    use crate::backend::{StoreBackend, TimeRange};
    use crate::query_ir::EventQuery;
    use crate::sqlite::SqliteStore;
    use std::sync::Arc;

    // 语料：3 kind × 2 actor × at 交错（钉值定宽 ns、µs 对齐；i 兼作
    // payload 标记——断言集按 payload["i"] 读行序）
    let corpus = [
        ("memories.added", "human:amy"),
        ("memories.approved", "dream"),
        ("memories.added", "dream"),
        ("conflicts.opened", "human:amy"),
        ("memories.approved", "human:amy"),
        ("conflicts.opened", "dream"),
    ];
    let pin_at = |i: usize| format!("2026-12-09T00:00:0{i}.000000000Z");

    // 六臂断言集（两后端同调用同读数；行序按 payload["i"] 钉值读）
    async fn arms(name: &str, b: &dyn StoreBackend) {
        let at = |i: usize| format!("2026-12-09T00:00:0{i}.000000000Z");
        let seq = |evs: &[crate::backend::Event]| {
            evs.iter()
                .map(|e| e.payload["i"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        // 臂1 全量：q 全空（kinds 空切片 = 全 kind）→ total=6、行序 at DESC
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: None,
            payload: &[],
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 10).await.unwrap();
        assert_eq!(total, 6, "[{name}] 臂1 全量 total");
        assert_eq!(
            seq(&rows),
            vec![5, 4, 3, 2, 1, 0],
            "[{name}] 臂1 行序 at DESC"
        );
        assert_eq!(rows[0].kind, "conflicts.opened", "[{name}] 行带 kind");
        assert_eq!(rows[0].actor, "dream", "[{name}] 行带 actor");
        assert_eq!(
            rows[0].at,
            at(5),
            "[{name}] at 读回钉值（定宽 ns 两后端同形）"
        );
        // 臂2 kinds 单值 → total 与行集均只该 kind
        let added = vec!["memories.added".to_string()];
        let q = EventQuery {
            kinds: &added,
            actor: None,
            range: None,
            payload: &[],
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 10).await.unwrap();
        assert_eq!(total, 2, "[{name}] 臂2 单 kind total");
        assert_eq!(seq(&rows), vec![2, 0], "[{name}] 臂2 行集只该 kind");
        // 臂3 kinds 双值 → 并集
        let two = vec!["memories.added".to_string(), "conflicts.opened".to_string()];
        let q = EventQuery {
            kinds: &two,
            actor: None,
            range: None,
            payload: &[],
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 10).await.unwrap();
        assert_eq!(total, 4, "[{name}] 臂3 双 kind 并集 total");
        assert_eq!(seq(&rows), vec![5, 3, 2, 0], "[{name}] 臂3 并集行集");
        // 臂4 actor 精确等值 → 单 actor
        let q = EventQuery {
            kinds: &[],
            actor: Some("dream"),
            range: None,
            payload: &[],
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 10).await.unwrap();
        assert_eq!(total, 3, "[{name}] 臂4 单 actor total");
        assert_eq!(seq(&rows), vec![5, 2, 1], "[{name}] 臂4 actor 精确");
        // 臂5 range（since = 最早第二条起，until = 最新行 at）→ 半开
        // 区间收窄：最老行（at(0)）被 since 排除、最新行（at(5)）被
        // until 不含排除，首行 = 第二新事件
        let range = TimeRange {
            since: Some(at(1)),
            until: Some(at(5)),
        };
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: Some(&range),
            payload: &[],
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 10).await.unwrap();
        assert_eq!(total, 4, "[{name}] 臂5 区间收窄 total");
        assert_eq!(
            seq(&rows),
            vec![4, 3, 2, 1],
            "[{name}] 臂5 半开区间 [at1, at5)"
        );
        assert_eq!(rows[0].at, at(4), "[{name}] 臂5 首行 = 第二新事件");
        // 臂6 limit=2 offset=2（q 全空）→ 窗口位移，total 恒 6（与窗口解耦）
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: None,
            payload: &[],
        };
        let (rows, total) = b.list_events_filtered(&q, 2, 2).await.unwrap();
        assert_eq!(seq(&rows), vec![3, 2], "[{name}] 臂6 offset 窗口位移");
        assert_eq!(total, 6, "[{name}] 臂6 total 与窗口解耦");
    }

    // sqlite：自建库播种 + 旁路连接钉 at（WAL 多连接写合法，
    // time_range_strict 同手法）
    {
        let dir = tempfile::tempdir().unwrap();
        let s = SqliteStore::open_with_dims(&dir.path().join("l.db"), 2).unwrap();
        let mut ids = Vec::new();
        for (i, (kind, actor)) in corpus.iter().enumerate() {
            ids.push(
                s.append_event(&NewEvent {
                    kind: (*kind).into(),
                    actor: (*actor).into(),
                    payload: serde_json::json!({ "i": i }),
                })
                .unwrap(),
            );
        }
        {
            let conn = rusqlite::Connection::open(dir.path().join("l.db")).unwrap();
            for (i, id) in ids.iter().enumerate() {
                conn.execute(
                    "UPDATE events SET at = ?1 WHERE id = ?2",
                    rusqlite::params![pin_at(i), id],
                )
                .unwrap();
            }
        }
        let b = Arc::new(s) as Arc<dyn StoreBackend>;
        arms("sqlite", b.as_ref()).await;
    }

    // pg：pg_only（未设 DSN → 跳过 PG 侧，sqlite 侧已断言）
    if let Some(case) = pg_only().await {
        let pg = &case.store;
        let mut ids = Vec::new();
        for (i, (kind, actor)) in corpus.iter().enumerate() {
            ids.push(
                pg.append_event(&NewEvent {
                    kind: (*kind).into(),
                    actor: (*actor).into(),
                    payload: serde_json::json!({ "i": i }),
                })
                .await
                .unwrap(),
            );
        }
        for (i, id) in ids.iter().enumerate() {
            sqlx::query("UPDATE events SET at = $1::timestamptz WHERE id = $2")
                .bind(pin_at(i))
                .bind(id)
                .execute(&pg.pool)
                .await
                .unwrap();
        }
        let b = Arc::new(pg.clone()) as Arc<dyn StoreBackend>;
        arms("pg", b.as_ref()).await;
    }
}

/// 审计位按值过滤双后端等价：四类值 × 行形态（键为真 / 为假 / JSON null / 键缺席 /
/// payload 是数组 / payload 是字符串标量 / 值是字符串 "true" / 值是数字 1 / 文本 / 空文本 /
/// payload 列为 SQL NULL——两后端该列都可空）逐臂同读数；COUNT 与窗口同栈；与 kinds /
/// actor / at 区间的 AND（占位编号顺延）；多条件 AND；offset 窗口。
/// 布尔与文本都是类型敏感的 JSON 等值：`true` 不命中字符串 "true" 与数字 1、文本 "1"
/// 不命中数字 1；`null` 命中 JSON null / 键缺席 / 非对象 payload / SQL NULL 四者（两后端同）。
/// at 钉值同 [`events_filtered_audit_window_equivalent`]；行以 id 认（非对象 / NULL payload
/// 带不了标记）。
#[tokio::test]
async fn events_filtered_payload_predicates_equivalent() {
    use crate::backend::StoreBackend;
    use crate::query_ir::{EventQuery, PayloadVal};
    use crate::sqlite::SqliteStore;
    use std::sync::Arc;

    let applied = "memory.edit_applied";
    #[rustfmt::skip]
    let corpus: Vec<(&str, serde_json::Value)> = vec![
        (applied, serde_json::json!({"target_pinned": true, "reason": "x"})),          // 0
        (applied, serde_json::json!({"target_pinned": false})),                        // 1
        (applied, serde_json::json!({"target_pinned": null})),                         // 2
        (applied, serde_json::json!({"other": 1})),                                    // 3 键缺席
        (applied, serde_json::json!([true, false])),                                   // 4 数组
        (applied, serde_json::json!("target_pinned")),                                 // 5 字符串标量
        (applied, serde_json::json!({"target_pinned": "true"})),                       // 6
        (applied, serde_json::json!({"target_pinned": 1})),                            // 7
        (applied, serde_json::json!({"target_pinned": "abc"})),                        // 8
        (applied, serde_json::json!({"target_pinned": ""})),                           // 9
        ("memories.added", serde_json::json!({"target_pinned": true})),                // 10 异 kind
        (applied, serde_json::json!({"target_pinned": true, "reason": "y"})),          // 11 actor 异
        (applied, serde_json::json!({"target_pinned": true})),                         // 12 落库后改成 SQL NULL
    ];
    fn pin_at(i: usize) -> String {
        format!("2026-12-10T00:00:{i:02}.000000000Z")
    }
    fn at(i: usize) -> String {
        pin_at(i)
    }

    // 全 kind、无 actor、无时间窗，只带 payload 谓词的一臂（limit 50 取全）
    async fn run(
        b: &dyn StoreBackend,
        payload: &[(String, PayloadVal)],
    ) -> (Vec<crate::backend::Event>, u64) {
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: None,
            payload,
        };
        b.list_events_filtered(&q, 0, 50).await.unwrap()
    }

    async fn arms(
        name: &str,
        b: &dyn StoreBackend,
        idx: &std::collections::HashMap<String, usize>,
    ) {
        // 行集读子：按 id 认回语料下标、升序（at 钉值序与下标同向，这里不锁行序）
        let ids = |rows: &[crate::backend::Event]| {
            let mut v: Vec<usize> = rows.iter().map(|e| idx[&e.id]).collect();
            v.sort_unstable();
            v
        };
        let k = |s: &str| s.to_string();
        let (rows, total) = run(b, &[(k("target_pinned"), PayloadVal::True)]).await;
        assert_eq!(
            (ids(&rows), total),
            (vec![0, 10, 11], 3),
            "[{name}] True：字符串 \"true\" 与数字 1 不命中"
        );
        let (rows, total) = run(b, &[(k("target_pinned"), PayloadVal::False)]).await;
        assert_eq!((ids(&rows), total), (vec![1], 1), "[{name}] False");
        let (rows, total) = run(b, &[(k("target_pinned"), PayloadVal::Null)]).await;
        assert_eq!(
            (ids(&rows), total),
            (vec![2, 3, 4, 5, 12], 5),
            "[{name}] Null：JSON null / 键缺席 / 非对象 payload / SQL NULL"
        );
        let (rows, total) = run(b, &[(k("target_pinned"), PayloadVal::NotNull)]).await;
        assert_eq!(
            (ids(&rows), total),
            (vec![0, 1, 6, 7, 8, 9, 10, 11], 8),
            "[{name}] NotNull：SQL NULL 不算非空"
        );
        let text = |v: &str| PayloadVal::Text(v.to_string());
        for (raw, want) in [
            ("abc", vec![8]),
            ("", vec![9]),
            ("true", vec![6]),
            ("1", vec![]),
        ] {
            let (rows, total) = run(b, &[(k("target_pinned"), text(raw))]).await;
            assert_eq!(
                (ids(&rows), total),
                (want.clone(), want.len() as u64),
                "[{name}] Text({raw:?})：数字 1 不是字符串"
            );
        }
        // 多条件 AND
        let (rows, total) = run(
            b,
            &[
                (k("target_pinned"), PayloadVal::True),
                (k("reason"), text("x")),
            ],
        )
        .await;
        assert_eq!((ids(&rows), total), (vec![0], 1), "[{name}] 两条件 AND");
        // 与 kinds 同栈 AND
        let added = vec!["memories.added".to_string()];
        let one = vec![(k("target_pinned"), PayloadVal::True)];
        let q = EventQuery {
            kinds: &added,
            actor: None,
            range: None,
            payload: &one,
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 50).await.unwrap();
        assert_eq!(
            (ids(&rows), total),
            (vec![10], 1),
            "[{name}] kind AND payload"
        );
        // 与 actor 同栈 AND
        let q = EventQuery {
            kinds: &[],
            actor: Some("dream"),
            range: None,
            payload: &one,
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 50).await.unwrap();
        assert_eq!(
            (ids(&rows), total),
            (vec![11], 1),
            "[{name}] actor AND payload"
        );
        // 与 at 区间同栈 AND（占位编号：两界在前、键在后）：[at1, at11) 内为真的是 10
        let range = crate::backend::TimeRange {
            since: Some(at(1)),
            until: Some(at(11)),
        };
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: Some(&range),
            payload: &one,
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 50).await.unwrap();
        assert_eq!(
            (ids(&rows), total),
            (vec![10], 1),
            "[{name}] at 区间 AND payload"
        );
        let null = vec![(k("target_pinned"), PayloadVal::Null)];
        let range = crate::backend::TimeRange {
            since: Some(at(3)),
            until: Some(at(6)),
        };
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: Some(&range),
            payload: &null,
        };
        let (rows, total) = b.list_events_filtered(&q, 0, 50).await.unwrap();
        assert_eq!(
            (ids(&rows), total),
            (vec![3, 4, 5], 3),
            "[{name}] at 区间 AND payload=null"
        );
        // 窗口与 COUNT 同栈：NotNull 8 行，limit=3 offset=6 → 窗口 2 行、total 8
        let not_null = vec![(k("target_pinned"), PayloadVal::NotNull)];
        let q = EventQuery {
            kinds: &[],
            actor: None,
            range: None,
            payload: &not_null,
        };
        let (rows, total) = b.list_events_filtered(&q, 6, 3).await.unwrap();
        assert_eq!(
            (rows.len(), total),
            (2, 8),
            "[{name}] offset 窗口与 total 解耦"
        );
        let raw: Vec<usize> = rows.iter().map(|e| idx[&e.id]).collect();
        assert_eq!(
            raw,
            vec![1, 0],
            "[{name}] 窗口是 at DESC 序的尾两行（下标 1、0）"
        );
    }

    // sqlite：自建库播种 + 旁路连接钉 at
    {
        let dir = tempfile::tempdir().unwrap();
        let s = SqliteStore::open_with_dims(&dir.path().join("l.db"), 2).unwrap();
        let mut idx = std::collections::HashMap::new();
        let mut ids = Vec::new();
        for (i, (kind, payload)) in corpus.iter().enumerate() {
            let actor = if i == 11 { "dream" } else { "svc" };
            let id = s
                .append_event(&NewEvent {
                    kind: (*kind).into(),
                    actor: actor.into(),
                    payload: payload.clone(),
                })
                .unwrap();
            idx.insert(id.clone(), i);
            ids.push(id);
        }
        {
            let conn = rusqlite::Connection::open(dir.path().join("l.db")).unwrap();
            for (i, id) in ids.iter().enumerate() {
                conn.execute(
                    "UPDATE events SET at = ?1 WHERE id = ?2",
                    rusqlite::params![pin_at(i), id],
                )
                .unwrap();
            }
            // 第 12 行的 payload 列改成 SQL NULL（append 落的是 JSON 文本，不是列 NULL）
            conn.execute(
                "UPDATE events SET payload = NULL WHERE id = ?1",
                rusqlite::params![ids[12]],
            )
            .unwrap();
        }
        let b = Arc::new(s) as Arc<dyn StoreBackend>;
        arms("sqlite", b.as_ref(), &idx).await;
    }

    // pg：pg_only（未设 DSN → 跳过 PG 侧，sqlite 侧已断言）
    if let Some(case) = pg_only().await {
        let pg = &case.store;
        let mut idx = std::collections::HashMap::new();
        let mut ids = Vec::new();
        for (i, (kind, payload)) in corpus.iter().enumerate() {
            let actor = if i == 11 { "dream" } else { "svc" };
            let id = pg
                .append_event(&NewEvent {
                    kind: (*kind).into(),
                    actor: actor.into(),
                    payload: payload.clone(),
                })
                .await
                .unwrap();
            idx.insert(id.clone(), i);
            ids.push(id);
        }
        for (i, id) in ids.iter().enumerate() {
            sqlx::query("UPDATE events SET at = $1::timestamptz WHERE id = $2")
                .bind(pin_at(i))
                .bind(id)
                .execute(&pg.pool)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE events SET payload = NULL WHERE id = $1")
            .bind(&ids[12])
            .execute(&pg.pool)
            .await
            .unwrap();
        let b = Arc::new(pg.clone()) as Arc<dyn StoreBackend>;
        arms("pg", b.as_ref(), &idx).await;
    }
}
