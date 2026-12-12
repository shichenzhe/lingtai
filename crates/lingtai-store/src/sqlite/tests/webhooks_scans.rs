//! webhooks 订阅表 v19 + 会话/未处理扫描
use super::transcripts::{nt, nt_owner};
use super::*;

// ---- webhooks 订阅表（v19）----

/// CRUD 全链 + 游标/增量读语义（sqlite 形态；PG 等价面见 pg.rs
/// `webhooks_crud_and_events_since_pg`）：create 游标初值 = 当时最大
/// event id（不回放历史）；list id 升序含 disabled；update 部分字段
/// None 不动 + 不存在行 None；delete 幂等；list_events_since ULID
/// 升序 + after_id 排他 + limit 截断。
#[test]
fn webhooks_crud_and_cursor_semantics() {
    let t = tmp_store();
    let s = &t.store;
    // 空库 create：游标空串、enabled、kinds 空
    let w0 = s
        .create_webhook("http://a.example/hook", "s0", &[])
        .unwrap();
    assert_eq!(w0.last_delivered_id, "");
    assert!(w0.enabled);
    assert!(w0.kinds.is_empty());
    // 追加两事件后再 create：游标 = 当时最大 event id
    let e1 = s
        .append_event(&NewEvent {
            kind: "handoff.created".into(),
            actor: "u1".into(),
            payload: serde_json::json!({"x": 1}),
        })
        .unwrap();
    let e2 = s
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "dream".into(),
            payload: serde_json::json!({}),
        })
        .unwrap();
    // 单调 ULID——同毫秒连插两事件 id 严格递增（游标
    // `WHERE id > cursor` 语义的地基；普通 ULID 同毫秒字典序随机）
    assert!(e1 < e2, "append 序即 id 字典序（单调 ULID）");
    let w1 = s
        .create_webhook("http://b.example/hook", "s1", &["handoff.*".into()])
        .unwrap();
    assert_eq!(
        w1.last_delivered_id, e2,
        "游标初值 = 当时最大 event id（不回放历史）"
    );
    // list：全量含 disabled 行；行 id 是普通 ULID（随机尾部），序断言
    // 按 id 定位（不依赖创建序 = 字典序的运气）
    let all = s.list_webhooks().unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|w| w.id == w0.id || w.id == w1.id));
    let got1 = all.iter().find(|w| w.id == w1.id).unwrap();
    assert_eq!(got1.kinds, vec!["handoff.*".to_string()]);
    // list 按 id 升序（确定性形态断言）
    assert!(all[0].id < all[1].id);
    // update：部分字段（None 不动）
    let upd = s
        .update_webhook(&w0.id, None, Some(&["memories.*".into()]), Some(false))
        .unwrap()
        .unwrap();
    assert_eq!(upd.url, "http://a.example/hook", "None 字段不动");
    assert_eq!(upd.kinds, vec!["memories.*".to_string()]);
    assert!(!upd.enabled);
    assert_eq!(upd.secret, "s0");
    // update 不存在行 → None
    assert!(
        s.update_webhook("01NOPE", Some("http://c.example"), None, None)
            .unwrap()
            .is_none()
    );
    // 游标推进 + list 回读（定位式——行 id 随机尾部不依赖序）
    s.set_webhook_cursor(&w1.id, &e2).unwrap();
    assert_eq!(
        s.list_webhooks()
            .unwrap()
            .iter()
            .find(|w| w.id == w1.id)
            .unwrap()
            .last_delivered_id,
        e2
    );
    // list_events_since：空 after 从头、ULID 升序、排他、limit
    let since = s.list_events_since("", 10).unwrap();
    assert_eq!(
        since.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec![e1.as_str(), e2.as_str()],
        "ULID 升序"
    );
    assert_eq!(since[0].payload["x"], 1, "payload 解码回 JSON 值");
    let after1 = s.list_events_since(&e1, 10).unwrap();
    assert_eq!(after1.len(), 1);
    assert_eq!(after1[0].id, e2);
    assert_eq!(s.list_events_since("", 1).unwrap().len(), 1, "limit 截断");
    // delete：true → 幂等 false
    assert!(s.delete_webhook(&w0.id).unwrap());
    assert!(!s.delete_webhook(&w0.id).unwrap(), "再删幂等 false");
    assert_eq!(s.list_webhooks().unwrap().len(), 1);
}

/// 游标读事件的 payload 解码失败上抛（fail-closed，与 PG 侧同口径）：
/// 脏行不得静默折成 Null 混进投递面。游标越过脏行后干净行照常可读。
#[test]
fn list_events_since_propagates_malformed_payload() {
    let t = tmp_store();
    let s = &t.store;
    let clean = s
        .append_event(&NewEvent {
            kind: "k.ok".into(),
            actor: "u".into(),
            payload: serde_json::json!({ "x": 1 }),
        })
        .unwrap();
    // 直插一条坏 payload（字典序在 clean 之后——本库 ULID 是小写串，
    // 用小写 z 才排在后面；append_event 自己写不出坏值，脏行只可能来自
    // 外部改库）
    let dirty = "01zzzzzzzzzzzzzzzzzzzzzzzz9";
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                dirty,
                "k.dirty",
                "u",
                "{not json",
                "2026-12-12T00:00:00.000000000Z"
            ],
        )
        .unwrap();
    }
    let err = s.list_events_since("", 10).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("decode event payload"), "{msg}");
    assert!(msg.contains(dirty), "报错须指名脏行 id：{msg}");
    // 干净行本身没问题：游标停在脏行之前时照常可读
    let before = s.list_events_since("", 1).unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].id, clean);
    // 越过脏行之后照常
    assert!(s.list_events_since(dirty, 10).unwrap().is_empty());
}

/// 审计浏览面同口径：`list_events_filtered` 的 payload 解码失败上抛
/// （fail-closed，与 PG 侧同口径——两个事件读面在坏行上表现一致）。
#[test]
fn list_events_filtered_propagates_malformed_payload() {
    let t = tmp_store();
    let s = &t.store;
    s.append_event(&NewEvent {
        kind: "k.ok".into(),
        actor: "u".into(),
        payload: serde_json::json!({ "x": 1 }),
    })
    .unwrap();
    let dirty = "01zzzzzzzzzzzzzzzzzzzzzzzz8";
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                dirty,
                "k.ok",
                "u",
                "{not json",
                "2026-12-12T00:00:00.000000000Z"
            ],
        )
        .unwrap();
    }
    let kinds = vec!["k.ok".to_string()];
    let q = crate::query_ir::EventQuery {
        kinds: &kinds,
        actor: None,
        range: None,
    };
    let err = s.list_events_filtered(&q, 0, 10).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("decode event payload"), "{msg}");
    assert!(msg.contains(dirty), "报错须指名脏行 id：{msg}");
}

/// L0 输入窗口（sqlite 侧）——at 降序、limit 截断、零库空集
/// （跨 machine 与 PG 的等价断言见 pg.rs 参数化用例）。
/// 窗口按 owner 过滤（请求者本人最近 N 会话）。
#[test]
fn recent_session_transcripts_orders_and_limits() {
    let s = tmp_store();
    assert!(
        s.recent_session_transcripts("default", 10)
            .unwrap()
            .is_empty()
    );
    let mut ids = Vec::new();
    for i in 0..3 {
        ids.push(
            s.upsert_transcript_tristate(&nt(&format!("s{i}"), "内容"), None)
                .unwrap()
                .record
                .id,
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let all = s.recent_session_transcripts("default", 10).unwrap();
    let got: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(got, [ids[2].as_str(), ids[1].as_str(), ids[0].as_str()]);
    let top1 = s.recent_session_transcripts("default", 1).unwrap();
    assert_eq!(top1.len(), 1);
    assert_eq!(top1[0].id, ids[2], "limit 取最新前 N");

    // owner 过滤——bob 的窗口只有 bob 的会话（default 的
    // 行不占窗口名额），default 的窗口不含 bob 的行
    let bob = s
        .upsert_transcript_tristate(&nt_owner("bob", "s-bob", "bob 的内容"), None)
        .unwrap()
        .record;
    let bob_win = s.recent_session_transcripts("bob", 10).unwrap();
    assert_eq!(
        bob_win.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        &[bob.id.as_str()],
        "bob 窗口只含本人会话"
    );
    let def_win = s.recent_session_transcripts("default", 10).unwrap();
    assert!(
        def_win.iter().all(|t| t.owner == "default"),
        "default 窗口不含 bob 的行"
    );
    assert_eq!(def_win.len(), 3, "窗口名额不被他人行占用");
    // 无行的 owner → 空集
    assert!(
        s.recent_session_transcripts("carol", 10)
            .unwrap()
            .is_empty(),
        "无本人行的 owner 空集"
    );
}

#[test]
fn unprocessed_transcripts_scans_by_ulid_order() {
    let s = tmp_store();
    // ULID 同毫秒内不保证字典序，插入间隔 2ms 确保时间戳递增
    let mut ids = Vec::new();
    for i in 0..3 {
        ids.push(
            s.upsert_transcript_tristate(&nt(&format!("s{i}"), "内容"), None)
                .unwrap()
                .record
                .id,
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let sids: Vec<&str> = ids.iter().map(String::as_str).collect();

    // 无水位：全量，按 id 升序
    let all = s.unprocessed_transcripts(None, 10, false).unwrap();
    assert_eq!(
        all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        sids,
        "ULID 字典序 = 时间序"
    );

    // 水位 = 第一条 → 剩余两条
    let rest = s.unprocessed_transcripts(Some(sids[0]), 10, false).unwrap();
    assert_eq!(
        rest.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        &sids[1..]
    );

    // limit 生效
    let one = s.unprocessed_transcripts(Some(sids[0]), 1, false).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].id, sids[1]);

    // 水位 = 最后一条 → 空
    assert!(
        s.unprocessed_transcripts(Some(sids[2]), 10, false)
            .unwrap()
            .is_empty()
    );
}
