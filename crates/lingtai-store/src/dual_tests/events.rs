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
