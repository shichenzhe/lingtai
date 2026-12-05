//! 快照件三态 + events 追加与过滤读
use super::*;

#[test]
fn snapshot_restores() {
    let s = tmp_store();
    s.add_memory(&nm("one")).unwrap();
    s.add_memory(&nm("two")).unwrap();
    let snap = tempfile::NamedTempFile::new().unwrap();
    s.snapshot_to(snap.path()).unwrap();
    let s2 = SqliteStore::open(snap.path()).unwrap();
    assert_eq!(
        s2.list_memories(None, None, None, None, None, 10, 0)
            .unwrap()
            .len(),
        2
    );
}

/// 成功路径不留 .tmp——两步落盘（临时名 + rename）
/// 后正式名完整、临时名消失。
#[test]
fn snapshot_leaves_no_tmp_leftover() {
    let s = tmp_store();
    s.add_memory(&nm("原子快照")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dst = dir.path().join("lingtai-20260101T000000.db");
    s.snapshot_to(&dst).unwrap();
    assert!(dst.is_file(), "正式名应完整落盘");
    assert!(
        !crate::backend::snapshot_tmp_path(&dst).exists(),
        "rename 后不得残留 .tmp"
    );
}

/// 写临时名阶段失败（临时路径被占为目录 →
/// `VACUUM INTO` 拒绝）→ 正式名**不存在**——半成品只可能以 .tmp 形态
/// 残留，恢复侧只认正式名即天然安全。
#[test]
fn snapshot_failure_leaves_no_official_file() {
    let s = tmp_store();
    s.add_memory(&nm("失败快照")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dst = dir.path().join("lingtai-20260101T000000.db");
    std::fs::create_dir_all(crate::backend::snapshot_tmp_path(&dst)).unwrap(); // 占住临时名
    assert!(s.snapshot_to(&dst).is_err(), "VACUUM INTO 目标被占应报错");
    assert!(!dst.exists(), "失败时正式名不得存在（原子性）");
}

#[test]
fn events_append_and_list() {
    let s = tmp_store();
    let id = s
        .append_event(&NewEvent {
            kind: "hook".into(),
            actor: "claude-code".into(),
            payload: serde_json::json!({"x": 1}),
        })
        .unwrap();
    assert_eq!(id.len(), 26);
    let evs = s.list_recent_events(5).unwrap();
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].1, "hook");
}

/// `list_events_by_kind`——kind 过滤（异 kind 不串）、最近 N 条
/// `at DESC` 倒序、limit 截断、payload TEXT 解码回 JSON 值、无该 kind
/// 空集。PG 侧等价由 pg.rs dual_tests 的同款用例锁定。
#[test]
fn events_list_by_kind_filters_orders_and_decodes() {
    let s = tmp_store();
    let mut ids = Vec::new();
    for i in 0..3 {
        ids.push(
            s.append_event(&NewEvent {
                kind: "memories.approved".into(),
                actor: "dream".into(),
                payload: serde_json::json!({
                    "memory_id": format!("01mem{i}"),
                    "pipeline": "encode",
                    "reason": "auto: encode",
                }),
            })
            .unwrap(),
        );
        s.append_event(&NewEvent {
            kind: "dream.encode".into(),
            actor: "dream".into(),
            payload: serde_json::json!({"n": i}),
        })
        .unwrap();
    }
    // limit 截断 + kind 过滤 + 最近在前（at DESC——纳秒壁钟严格递增）
    let evs = s.list_events_by_kind("memories.approved", 2).unwrap();
    assert_eq!(evs.len(), 2, "limit 截断");
    assert_eq!(evs[0].id, ids[2], "最新（后插入）在前");
    assert_eq!(evs[1].id, ids[1], "次新在二");
    for e in &evs {
        assert_eq!(e.kind, "memories.approved", "kind 过滤（异 kind 不串）");
        assert_eq!(e.actor, "dream");
        assert_eq!(e.payload["pipeline"], "encode", "payload 解码回 JSON 值");
        assert_eq!(e.payload["reason"], "auto: encode");
        assert!(e.at.ends_with('Z'), "RFC3339 UTC 串形态");
    }
    // 全量（limit 高于在场数）+ 无该 kind 空集
    let all = s.list_events_by_kind("memories.approved", 10).unwrap();
    assert_eq!(all.len(), 3, "dream.encode 的 3 条不串入");
    assert!(
        s.list_events_by_kind("no.such.kind", 5).unwrap().is_empty(),
        "无该 kind → 空集"
    );
}

// 以下测试覆盖 Step 3 明确要求、但六个基础测试未触达的行为。
