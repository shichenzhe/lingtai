//! schema 版本门/PRAGMA/set_status/as-of/快照解析
use super::*;

/// 版本拒绝门表驱动（批 14 T5 表驱动化：旧双测断言并集逐行迁移）。
/// 两方向对称：过旧（0 < user_version < SQLITE_SCHEMA_VERSION 的历史
/// 中间态库——最低版本拒绝门）/ 过新（前向降级守卫：更新版本程序
/// 创建的库拒绝降级打开）。共同铁则：明确报错含版本号、绝不静默
/// 盖版本号 / 跑旧迁移（拒开后 user_version 原样，升级程序回来仍能
/// 识别；重复打开仍拒绝）。
#[test]
fn open_rejects_wrong_schema_version_table_driven() {
    struct Row {
        label: &'static str,
        delta: i64,
        reject_msg: &'static str,
        needles: Vec<String>,
    }
    let cases = [
        Row {
            label: "过旧",
            delta: -1,
            reject_msg: "旧版本库必须被拒绝门拦截",
            needles: vec![
                "过旧".to_string(),
                format!("user_version={}", SQLITE_SCHEMA_VERSION - 1),
            ],
        },
        Row {
            label: "过新",
            delta: 1,
            reject_msg: "未来版本库必须拒绝降级打开",
            needles: vec![
                "拒绝降级".to_string(),
                format!("{}", SQLITE_SCHEMA_VERSION + 1),
                format!("{SQLITE_SCHEMA_VERSION}"),
            ],
        },
    ];
    for case in &cases {
        let stamped = SQLITE_SCHEMA_VERSION + case.delta;
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.pragma_update(None, "user_version", stamped).unwrap();
        }
        let err = match SqliteStore::open(f.path()) {
            Ok(_) => panic!("{}（user_version={stamped}）", case.reject_msg),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        for n in &case.needles {
            assert!(
                msg.contains(n.as_str()),
                "{}：错误链应含 {n:?}：{msg}",
                case.label
            );
        }
        // 拒开后不得改写版本号（库保持原样）
        let version: i64 = {
            let c = Connection::open(f.path()).unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(
            version, stamped,
            "{}：拒开后不得改写 user_version",
            case.label
        );
        // 重复打开仍拒绝
        assert!(
            SqliteStore::open(f.path()).is_err(),
            "{}：重复打开仍拒绝",
            case.label
        );
    }
}

/// 迁移折叠（两段式）现役路冒烟：v25 已记账但**全部结构缺席**的极端
/// 残态库（空文件手盖章 25——等价于全表被 DROP 后的旧形态库）→ open
/// 走自愈分支（结构探针序贯收敛：DDL 基线 → mem_vec → … → v16/v17/
/// v24 列链）应重建出可用 v25 形态且功能照常。dream_state、v2 会话
/// 去重索引与 gen_cache（批 H 随 L0 退役去自愈）是**新库初始化序列
/// 专属步**（无自愈探针，折叠前后同语义）
/// ——本极端态不补，不作断言面。
#[test]
fn open_v25_stamped_empty_db_heals_to_working_shape() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lingtai.db");
    {
        let c = Connection::open(&path).unwrap();
        c.pragma_update(None, "user_version", SQLITE_SCHEMA_VERSION)
            .unwrap();
    }
    let s = SqliteStore::open_with_dims(&path, 2).unwrap();
    {
        let conn = s.inner.conn.lock().unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不重拨版本账");
        // 自愈序贯收敛的代表性形态锚：探针序 = 原版本序（v8 建 users
        // → v16 重建去 token_hash → v17 加 expires_at → v24 兜回档案列）
        for probe in [
            "SELECT owner FROM transcripts LIMIT 0",
            "SELECT expires_at FROM user_tokens LIMIT 0",
            "SELECT display_name, email FROM users LIMIT 0",
            "SELECT trigger_at, fired_at FROM memories LIMIT 0",
            "SELECT name FROM scope_meta LIMIT 0",
            "SELECT occurred_at FROM memories LIMIT 0",
            "SELECT pinned FROM memories LIMIT 0",
        ] {
            conn.execute_batch(probe)
                .expect("自愈后列应齐（探针序未破坏序贯收敛）");
        }
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN \
                 ('memories','transcripts','events','mem_vec','transcript_vec',\
                  'scope_acl','users','user_tokens','memory_edges',\
                  'project_team','handoffs','entities','entity_relations',\
                  'entity_aliases','team_members','scope_meta','webhooks','conflicts',\
                  'mem_vec_hash')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 19, "自愈应补齐全部结构表");
        let view: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master \
                 WHERE type='view' AND name='v_scope_visible'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(view, 1, "两段共享尾应建 v_scope_visible");
    }
    // 功能面：自愈后读写照常
    let m = s.add_memory(&nm("盖章空库自愈后的新记忆")).unwrap();
    let got = s.get_memory(&m.id).unwrap().unwrap();
    assert_eq!(got.body, "盖章空库自愈后的新记忆");
}

#[test]
fn open_sets_pragmas_and_user_version() {
    let f = tempfile::NamedTempFile::new().unwrap();
    let s = SqliteStore::open(f.path()).unwrap();
    let c = s.inner.conn.lock().unwrap();
    let user_version: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    let journal: String = c
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let foreign_keys: i64 = c
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(user_version, SQLITE_SCHEMA_VERSION);
    assert_eq!(journal, "wal");
    assert_eq!(foreign_keys, 1);
}

#[test]
fn set_status_snapshots_and_updates() {
    let s = tmp_store();
    let m = s.add_memory(&nm("v1")).unwrap();
    let m2 = s
        .set_status(&m.id, MemoryStatus::Active, "human:hjx", "确认无误", None)
        .unwrap();
    assert_eq!(m2.status, MemoryStatus::Active);
    assert_eq!(m2.body, "v1"); // 只改状态，内容不动
    assert_eq!(m2.created_at, m.created_at); // created_at 不变
    assert!(m2.modified_at >= m.modified_at); // modified_at 刷新
    let (n, snap): (i64, String) = {
        let c = s.inner.conn.lock().unwrap();
        c.query_row(
            "SELECT count(*), (SELECT snapshot FROM memory_versions WHERE memory_id = ?1 LIMIT 1) \
             FROM memory_versions WHERE memory_id = ?1",
            [&m.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(n, 1);
    assert!(snap.contains("\"body\":\"v1\"")); // 快照是旧行整体 JSON
}

#[test]
fn missing_entities_return_none_or_err() {
    let s = tmp_store();
    assert!(s.get_memory("nope").unwrap().is_none());
    assert!(s.get_transcript("nope").unwrap().is_none());
    assert!(
        s.update_memory("nope", &nm("v1"), "human:hjx", "r")
            .is_err()
    );
    assert!(
        s.set_status("nope", MemoryStatus::Active, "human:hjx", "r", None)
            .is_err()
    );
}

/// TOCTOU 收口：archived 守卫下沉 store 层单事务条件更新。
/// 不变式"不得把 archived 行改写为非 archived 状态"在 UPDATE 的 WHERE
/// 里原子判定——调用方 get→act 之间被并发归档的过期合并写不再复活行，
/// 且被拒写连同其版本快照一并回滚。
#[test]
fn update_and_set_status_guard_archived_atomically() {
    let s = tmp_store();
    let m = s.add_memory(&nm("v1")).unwrap();
    s.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档", None)
        .unwrap();

    // 稳态保持：整体更新携带的 status 与行一致（archived→archived）放行
    // （watch upsert 对已归档文件条目的更新依赖此语义）
    let mut same = nm("v2-archived");
    same.status = MemoryStatus::Archived;
    let m2 = s
        .update_memory(&m.id, &same, "human:hjx", "归档后改正文")
        .unwrap();
    assert_eq!(m2.status, MemoryStatus::Archived);
    assert_eq!(m2.body, "v2-archived");

    // 竞态本体：调用方在归档前 get 的过期合并值（status=pending）整体写
    // 回 → 条件更新原子拒绝，行保持 archived，版本链不为被拒写 +1
    let stale = nm("v3-stale-pending");
    let versions_before = s.list_versions(&m.id).unwrap().len();
    let err = s
        .update_memory(&m.id, &stale, "human:hjx", "edit via PATCH")
        .unwrap_err();
    assert!(
        matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::IllegalTransition(_))
        ),
        "过期合并写应被 IllegalTransition 拒绝（得 {err}）"
    );
    let got = s.get_memory(&m.id).unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived, "被拒写不得复活归档行");
    assert_eq!(got.body, "v2-archived", "被拒写不得改动正文");
    assert_eq!(
        s.list_versions(&m.id).unwrap().len(),
        versions_before,
        "被拒写的版本快照随事务回滚"
    );

    // set_status 同守卫：archived→active 拒；archived→archived 幂等放行
    let err = s
        .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复活未遂", None)
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<CoreError>(),
        Some(CoreError::IllegalTransition(_))
    ));
    assert_eq!(
        s.get_memory(&m.id).unwrap().unwrap().status,
        MemoryStatus::Archived
    );
    s.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "幂等归档", None)
        .unwrap();

    // 缺 id 的错误种类保持 NotFound（api 层 404 语义的根）
    assert!(matches!(
        s.update_memory("nope", &nm("x"), "human:hjx", "r")
            .unwrap_err()
            .downcast_ref::<CoreError>(),
        Some(CoreError::NotFound(_))
    ));
    assert!(matches!(
        s.set_status("nope", MemoryStatus::Active, "human:hjx", "r", None)
            .unwrap_err()
            .downcast_ref::<CoreError>(),
        Some(CoreError::NotFound(_))
    ));
}

/// `get_memory_quiet` 不触 `last_accessed_at`（授权探查专用
/// 无副作用读——REST set_status/rollback/versions 的 scope 预取不得
/// 污染 recency 信号；对照 `get_memory` 命中即刷新）。
#[test]
fn get_memory_quiet_does_not_touch_last_accessed() {
    let s = tmp_store();
    let m = s.add_memory(&nm("quiet read probe")).unwrap();
    // 白盒回拨一个早时间（NULL 与早值两态都验证：新行 last_accessed_at
    // 置 NULL，quiet 读后应保持 NULL）
    assert!(
        m.last_accessed_at.is_none(),
        "新行 last_accessed_at 应为 NULL"
    );
    let q = s.get_memory_quiet(&m.id).unwrap().unwrap();
    assert!(
        q.last_accessed_at.is_none(),
        "quiet 读不得置 last_accessed_at"
    );
    // 置早值后 quiet 读原样带回
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "UPDATE memories SET last_accessed_at = '2020-01-01T00:00:00.000000000Z'",
            [],
        )
        .unwrap();
    }
    let q = s.get_memory_quiet(&m.id).unwrap().unwrap();
    assert_eq!(
        q.last_accessed_at.as_deref(),
        Some("2020-01-01T00:00:00.000000000Z"),
        "quiet 读原样带回早值"
    );
    // 对照：get_memory 命中即刷新（既有语义）
    let touched = s.get_memory(&m.id).unwrap().unwrap();
    assert!(
        touched.last_accessed_at.as_deref().unwrap_or("") > "2020-01-01",
        "get_memory 刷新 last_accessed_at"
    );
    // 未知 id：quiet 同 get 语义 None
    assert!(s.get_memory_quiet("nope").unwrap().is_none());
}

/// `get_memory_as_of` 定界与边界：夹具 add → update 改
/// body → set_status 归档 → 稳态 update（archived→archived 放行），白盒
/// 把三条快照的 at 回拨到定宽串定值——区间语义（快照 N = 第 N 次变更
/// 前状态：`at(vK) <= T < at(vK+1)` → v_{K+1} 快照）/ 边界（T ==
/// at(vK) 原串 → 严格大于 → v_{K+1}）/ version_no 配对 / quiet /
/// 未知与空入参 / rollback 追加快照不打扰旧区间，逐项锁死。
#[test]
fn get_memory_as_of_intervals_and_boundaries() {
    let s = tmp_store();
    let m = s.add_memory(&nm("body-v1")).unwrap();
    let m2 = s
        .update_memory(&m.id, &nm("body-v2"), "human:hjx", "第一次改写")
        .unwrap();
    let m3 = s
        .set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档", None)
        .unwrap();
    let mut u4 = nm("body-v4");
    u4.status = MemoryStatus::Archived; // 稳态保持：archived→archived 放行
    let m4 = s
        .update_memory(&m.id, &u4, "human:hjx", "归档后修正")
        .unwrap();

    // 白盒回拨三条快照 at 到定值（区间边界确定化；定宽串同长度，
    // 字典序 = 时间序）
    let at1 = "2026-03-01T00:00:00.000000010Z";
    let at2 = "2026-03-01T00:00:00.000000020Z";
    let at3 = "2026-03-01T00:00:00.000000030Z";
    {
        let c = s.inner.conn.lock().unwrap();
        for (vn, at) in [(1i64, at1), (2, at2), (3, at3)] {
            c.execute(
                "UPDATE memory_versions SET at = ?1 WHERE memory_id = ?2 AND version_no = ?3",
                params![at, m.id, vn],
            )
            .unwrap();
        }
    }

    // 1) T < at(v1) → v1 初态（add 返回原样 12 字段）+ version_no=1
    let (got, vn) = s
        .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000005Z")
        .unwrap()
        .unwrap();
    assert_eq!(vn, Some(1));
    assert_eq!(got, m, "T < at(v1) 应直取 v1 快照（add 时形态）");

    // 2) at(v1) < T < at(v2) → v2 快照（第一次变更后、第二次前）
    let (got, vn) = s
        .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000015Z")
        .unwrap()
        .unwrap();
    assert_eq!(vn, Some(2));
    assert_eq!(got, m2, "区间 (at(v1), at(v2)) 应取 v2 快照");

    // 3) at(v2) < T < at(v3) → v3 快照（第二次变更后、第三次前）
    let (got, vn) = s
        .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000025Z")
        .unwrap()
        .unwrap();
    assert_eq!(vn, Some(3));
    assert_eq!(got, m3, "区间 (at(v2), at(v3)) 应取 v3 快照");

    // 4) T > at(末条) → 当前行（quiet 形态）+ version_no=None
    let (got, vn) = s
        .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000035Z")
        .unwrap()
        .unwrap();
    assert_eq!(vn, None);
    assert_eq!(got, s.get_memory_quiet(&m.id).unwrap().unwrap());
    assert_eq!(got, m4);

    // 5) 边界：T == at(vK) 原串 → v_{K+1}（严格大于语义，at 原串回查）
    let (got, vn) = s.get_memory_as_of(&m.id, at1).unwrap().unwrap();
    assert_eq!(vn, Some(2), "T == at(v1) → v2 形态");
    assert_eq!(got, m2);
    let (got, vn) = s.get_memory_as_of(&m.id, at2).unwrap().unwrap();
    assert_eq!(vn, Some(3), "T == at(v2) → v3 形态");
    assert_eq!(got, m3);
    let (got, vn) = s.get_memory_as_of(&m.id, at3).unwrap().unwrap();
    assert_eq!(vn, None, "T == at(末条) → 当前行（无 at > T 的快照）");
    assert_eq!(got, m4);

    // 7) 未知 id → None；空 id / 空 at / 纯空白 → Invalid
    assert!(s.get_memory_as_of("nope", at1).unwrap().is_none());
    for (id, at) in [("", at1), (&m.id, ""), ("  ", at1), (&m.id, "  ")] {
        let err = s.get_memory_as_of(id, at).unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "空入参应 Invalid（得 {err}）"
        );
    }

    // 8) quiet：快照与当前行两路径都不触 last_accessed_at（预置早值比对）
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "UPDATE memories SET last_accessed_at = '2020-01-01T00:00:00.000000000Z' \
             WHERE id = ?1",
            params![m.id],
        )
        .unwrap();
    }
    let _ = s.get_memory_as_of(&m.id, at1).unwrap().unwrap(); // 快照路径
    let _ = s.get_memory_as_of(&m.id, at3).unwrap().unwrap(); // 当前行路径
    let q = s.get_memory_quiet(&m.id).unwrap().unwrap();
    assert_eq!(
        q.last_accessed_at.as_deref(),
        Some("2020-01-01T00:00:00.000000000Z"),
        "as-of 两路径均不得触 last_accessed_at"
    );

    // 6) rollback 追加快照不打扰旧区间：跨回滚 as-of 正确
    // （v4 快照 = 回滚前当前行——quiet 步已置 last_accessed_at，以
    // 回滚前实读行为对照，不以 m4 对照）
    let pre_rollback = s.get_memory_quiet(&m.id).unwrap().unwrap();
    let restored = s.rollback_memory(&m.id, 1, "human:hjx", None).unwrap();
    assert_eq!(restored.memory.body, "body-v1");
    assert_eq!(restored.previous, pre_rollback, "前像 = 回滚前实读的那一行");
    let (got, vn) = s
        .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000005Z")
        .unwrap()
        .unwrap();
    assert_eq!(vn, Some(1), "回滚后旧区间原样（v1 定界不动）");
    assert_eq!(got, m);
    // at(v3) 与 at(v4)=now 之间 → v4 快照（回滚前置态在链）
    let (got, vn) = s
        .get_memory_as_of(&m.id, "2026-06-01T00:00:00.000000000Z")
        .unwrap()
        .unwrap();
    assert_eq!(vn, Some(4), "回滚前置态应为 v4 快照");
    assert_eq!(got, pre_rollback);
    // T >= at(v4)（远未来）→ 回滚后当前行
    let (got, vn) = s
        .get_memory_as_of(&m.id, "2999-01-01T00:00:00.000000000Z")
        .unwrap()
        .unwrap();
    assert_eq!(vn, None);
    assert_eq!(got.body, "body-v1");
    assert_eq!(got.status, MemoryStatus::Pending, "回滚还原 v1 状态");
}

/// `parse_snapshot_full`：`memory_snapshot_json` 产出的 14 键
/// JSON → [`Memory`] 全字段往返（type/status 串 → enum；tags/sources
/// Vec；可空键 null 容忍）；必填键缺失 / 坏枚举串 → Invalid。
#[test]
fn parse_snapshot_full_roundtrips_fourteen_keys() {
    let m = Memory {
        id: "01jtest00000000000000000000".into(),
        type_: MemoryType::Semantic,
        scope: "team:eng".into(),
        title: Some("标题".into()),
        body: "语义记忆正文".into(),
        confidence: 0.875,
        status: MemoryStatus::Active,
        tags: vec!["a".into(), "b".into()],
        sources: vec!["lt:t:abc".into()],
        created_at: "2026-03-01T00:00:00.000000001Z".into(),
        modified_at: "2026-03-02T00:00:00.000000002Z".into(),
        last_accessed_at: Some("2026-03-03T00:00:00.000000003Z".into()),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: "2024-03-12T01:00:00.000000000Z".into(),
        pinned: true,
    };
    let got = parse_snapshot_full(&memory_snapshot_json(&m).unwrap()).unwrap();
    assert_eq!(got, m, "14 键全行往返");

    // 可空键 null 容忍（title / last_accessed_at → None）
    let mut bare = m.clone();
    bare.title = None;
    bare.last_accessed_at = None;
    let got = parse_snapshot_full(&memory_snapshot_json(&bare).unwrap()).unwrap();
    assert_eq!(got, bare, "可空键 null 容忍");

    // 必填键缺失 → Invalid（防脏数据静默成空行）
    let raw = memory_snapshot_json(&m).unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();

    // 旧 12 键快照（列落地前的版本链行）：缺键回落快照 created_at；
    // rollback 解析形状对缺键给 None（= 保留库内现值）
    let mut legacy = v.as_object().unwrap().clone();
    legacy.remove("occurred_at");
    let legacy_raw = serde_json::to_string(&legacy).unwrap();
    let got = parse_snapshot_full(&legacy_raw).unwrap();
    assert_eq!(got.occurred_at, m.created_at, "缺键回落快照 created_at");
    let row: SnapshotRow = serde_json::from_str(&legacy_raw).unwrap();
    assert!(row.occurred_at.is_none(), "缺键 → None");

    // 旧 13 键快照（置顶列落地前的版本链行）：缺键 = 当时没有置顶；
    // rollback 解析形状对缺键给 None（= 保留库内现值）
    let mut legacy_pinned = v.as_object().unwrap().clone();
    legacy_pinned.remove("pinned");
    let legacy_pinned_raw = serde_json::to_string(&legacy_pinned).unwrap();
    let got = parse_snapshot_full(&legacy_pinned_raw).unwrap();
    assert!(!got.pinned, "缺键 = 当时没有置顶");
    let row: SnapshotRow = serde_json::from_str(&legacy_pinned_raw).unwrap();
    assert!(row.pinned.is_none(), "缺键 → None");

    let mut missing = v.as_object().unwrap().clone();
    missing.remove("body");
    let err = parse_snapshot_full(&serde_json::to_string(&missing).unwrap()).unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "缺必填键应 Invalid（得 {err}）"
    );
    // 坏枚举串 → Invalid（type/status 走 from_str）
    let mut bad_type = v.as_object().unwrap().clone();
    bad_type.insert("type".into(), serde_json::json!("nope"));
    let err = parse_snapshot_full(&serde_json::to_string(&bad_type).unwrap()).unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "坏 type 串应 Invalid（得 {err}）"
    );
    let mut bad_status = v.as_object().unwrap().clone();
    bad_status.insert("status".into(), serde_json::json!("nope"));
    let err = parse_snapshot_full(&serde_json::to_string(&bad_status).unwrap()).unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "坏 status 串应 Invalid（得 {err}）"
    );
}

#[test]
fn list_memories_filters_and_limits() {
    let s = tmp_store();
    s.add_memory(&NewMemory {
        type_: MemoryType::Semantic,
        scope: "team:eng".into(),
        title: None,
        body: "语义记忆正文至少十个字符".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .unwrap();
    s.add_memory(&nm("episodic one")).unwrap();
    s.add_memory(&nm("episodic two")).unwrap();

    let sem = s
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::Semantic)),
            Some(&MemoryStatus::Active),
            Some(&["team:eng".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .unwrap();
    assert_eq!(sem.len(), 1);
    assert_eq!(sem[0].type_, MemoryType::Semantic);

    let pending = s
        .list_memories(None, Some(&MemoryStatus::Pending), None, None, None, 10, 0)
        .unwrap();
    assert_eq!(pending.len(), 2);
    assert!(pending.iter().all(|m| m.scope == "personal:hjx"));

    let limited = s.list_memories(None, None, None, None, None, 1, 0).unwrap(); // SQL LIMIT 生效
    assert_eq!(limited.len(), 1);
}
