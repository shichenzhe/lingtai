//! handoffs 交接单 v13 + 提案族 edit/deprecate/apply
use super::*;

// ---- handoffs 交接单——v13 迁移 + CRUD 全链 + 自愈 + reachable ----

/// 迁移自愈：`user_version=13` 已记账但 handoffs 被 DROP → 重开
/// info 日志 + 补建（表 + 三索引同事务，v29 批起含池单
/// idx_handoffs_team）；版本不重拨；补建后 DAO 可写
/// （空表重建——教义同 memory_edges/scope_acl 先例）。
#[tokio::test]
async fn handoff_v13_selfheal_rebuilds_empty_table() {
    let f = tempfile::NamedTempFile::new().unwrap();
    {
        let s = SqliteStore::open(f.path()).unwrap();
        let v: i64 = {
            let c = s.inner.conn.lock().unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：新库直开即 v13");
        let c = s.inner.conn.lock().unwrap();
        c.execute_batch("DROP TABLE handoffs;").unwrap();
    }
    let s2 = SqliteStore::open(f.path()).unwrap();
    {
        let c = s2.inner.conn.lock().unwrap();
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='handoffs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "自愈应补建 handoffs 表");
        let idx: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN \
                 ('idx_handoffs_inbox', 'idx_handoffs_outbox', 'idx_handoffs_team')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 3, "三索引应同批补建（含池单 idx_handoffs_team）");
        let rows: i64 = c
            .query_row("SELECT count(*) FROM handoffs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "空表重建（既有交接单不恢复）");
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不得重拨版本");
    }
    // 补建后 DAO 可用（同步 DAO 直用——concrete store 上固有方法
    // 优先于 trait 方法，add_memory 自愈用例同形态）：建单初态 pending
    let h = s2
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: Some("bob".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .unwrap();
    assert_eq!(h.status, HandoffStatus::Pending);
}

/// v29 升级路径（交接单团队池批）：v28 形态 handoffs（to_user NOT
/// NULL、无 to_team）+ 存量定向单与续交链 → `migrate_v29` 表重建——
/// 16 存量列全拷（行保留、parent 链不丢）、to_team 落列恒 NULL、三索引
/// 重建、幂等（守卫跳过）；重建在 FK 开启的连接上执行——SQLite 官方
/// 表重建配方（DROP 前关 FK、成功后还开）由函数自带。
#[test]
fn handoff_v29_rebuild_preserves_rows_and_is_idempotent() {
    let s = tmp_store();
    let c = s.inner.conn.lock().unwrap();
    // 拆回 v28 形态（本批之前的 MIGRATE_V13 本体）
    c.execute_batch(
        "DROP TABLE handoffs;
         CREATE TABLE handoffs (
           id TEXT PRIMARY KEY,
           from_user TEXT NOT NULL,
           from_machine TEXT,
           from_agent TEXT,
           to_user TEXT NOT NULL,
           to_machine TEXT,
           to_agent TEXT,
           note TEXT NOT NULL,
           docs TEXT NOT NULL DEFAULT '[]',
           memory_snapshots TEXT NOT NULL DEFAULT '[]',
           session_refs TEXT NOT NULL DEFAULT '[]',
           parent_handoff_id TEXT REFERENCES handoffs(id),
           status TEXT NOT NULL,
           created_at TEXT NOT NULL,
           accepted_at TEXT,
           closed_at TEXT
         );
         INSERT INTO handoffs (id, from_user, to_user, note, status, created_at) VALUES
           ('01jdz0v29old0000000000000', 'alice', 'bob', '{}', 'pending',
            '2026-12-16T00:00:00Z');
         INSERT INTO handoffs (id, from_user, to_user, parent_handoff_id, note, status,
             created_at) VALUES
           ('01jdz0v29chain00000000000', 'alice', 'carol', '01jdz0v29old0000000000000',
            '{}', 'pending', '2026-12-16T00:00:01Z');",
    )
    .unwrap();
    migrate_v29(&c).expect("v29 表重建应成功（FK 开启形态下）");
    // 存量行保留：定向单 to_user 原值、to_team 恒 NULL
    let (to_user, to_team): (String, Option<String>) = c
        .query_row(
            "SELECT to_user, to_team FROM handoffs WHERE id = '01jdz0v29old0000000000000'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(to_user, "bob");
    assert_eq!(to_team, None, "新列落列恒 NULL（存量不回填）");
    let chain: i64 = c
        .query_row(
            "SELECT count(*) FROM handoffs WHERE parent_handoff_id = \
             '01jdz0v29old0000000000000'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(chain, 1, "续交链（parent_handoff_id）不丢");
    // to_user 可空生效：池单裸插（DAO 面扩形在后续任务，先走直 SQL）
    c.execute(
        "INSERT INTO handoffs (id, from_user, to_user, to_team, note, status, created_at) \
         VALUES ('01jdz0v29pool0000000000000', 'alice', NULL, 'team:eng', '{}', 'pending', \
         '2026-12-16T00:00:02Z')",
        [],
    )
    .unwrap();
    // 三索引重建（重建表连带旧索引消亡，须补齐含新 idx_handoffs_team）
    let idx: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN \
             ('idx_handoffs_inbox', 'idx_handoffs_outbox', 'idx_handoffs_team')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(idx, 3, "重建后三索引应齐");
    // FK 还开（官方配方的关 FK 只在重建事务内）
    let fk: i64 = c
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fk, 1, "重建后 foreign_keys 应还开");
    // 幂等：守卫见 to_team 在场即跳过，不炸不变
    migrate_v29(&c).expect("v29 幂等重跑应跳过");
    let n: i64 = c
        .query_row("SELECT count(*) FROM handoffs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 3, "幂等重跑不得增减行");
}

/// v29 残态自愈：`user_version=29` 已记账但 handoffs 被手工拆回旧形态
/// （DROP INDEX idx_handoffs_team + DROP COLUMN to_team——DBA 残态）→
/// 重开列探针重放 v29 表重建——列回来、三索引重建、存量行不丢；
/// 版本不重拨；自愈后 DAO 照常。
#[test]
fn handoff_v29_selfheal_readds_dropped_to_team() {
    let f = tempfile::NamedTempFile::new().unwrap();
    {
        let s = SqliteStore::open(f.path()).unwrap();
        s.create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: Some("bob".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .unwrap();
        let c = s.inner.conn.lock().unwrap();
        // 索引先拆（SQLite 拒绝 DROP 被索引的列）
        c.execute_batch(
            "DROP INDEX idx_handoffs_team;
             ALTER TABLE handoffs DROP COLUMN to_team;",
        )
        .unwrap();
        assert!(
            !column_exists(&c, "handoffs", "to_team").unwrap(),
            "前置：列已拆回旧形态"
        );
    }
    let s2 = SqliteStore::open(f.path()).unwrap();
    {
        let c = s2.inner.conn.lock().unwrap();
        assert!(
            column_exists(&c, "handoffs", "to_team").unwrap(),
            "自愈应补回 to_team 列"
        );
        // 存量行保留 + 补列恒 NULL（只补结构不触行）
        let (to_user, to_team): (String, Option<String>) = c
            .query_row("SELECT to_user, to_team FROM handoffs", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(to_user, "bob", "自愈不丢存量行");
        assert_eq!(to_team, None, "补列恒 NULL");
        let idx: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN \
                 ('idx_handoffs_inbox', 'idx_handoffs_outbox', 'idx_handoffs_team')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 3, "自愈应连同重建三索引（表重建连带）");
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不得重拨版本");
    }
    // 自愈后 DAO 照常
    let h = s2
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: Some("carol".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .unwrap();
    assert_eq!(h.status, HandoffStatus::Pending);
}

/// v29 新库路径：version==0 全序列直落新形态——v13 本体建出 to_user
/// 可空 + to_team 池位列 + 三索引；v29 步守卫跳过（幂等关系）。
#[test]
fn handoff_v13_new_shape_on_fresh_library_and_v29_guard_skips() {
    let s = tmp_store();
    let c = s.inner.conn.lock().unwrap();
    assert!(
        column_exists(&c, "handoffs", "to_team").unwrap(),
        "新库 v13 本体应直建 to_team 列"
    );
    // 池单裸插（to_user 留空 + to_team 定向团队）
    c.execute(
        "INSERT INTO handoffs (id, from_user, to_user, to_team, note, status, created_at) \
         VALUES ('01jdz0v29new0000000000000', 'alice', NULL, 'team:eng', '{}', 'pending', \
         '2026-12-16T00:00:00Z')",
        [],
    )
    .unwrap();
    let (tu, tt): (Option<String>, String) = c
        .query_row(
            "SELECT to_user, to_team FROM handoffs WHERE id = '01jdz0v29new0000000000000'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(tu, None, "to_user 可空生效");
    assert_eq!(tt, "team:eng");
    let idx: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN \
             ('idx_handoffs_inbox', 'idx_handoffs_outbox', 'idx_handoffs_team')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(idx, 3, "新库三索引应齐");
    // v29 在新形态上守卫跳过（全序列已跑过一次，再调一次证明幂等）
    migrate_v29(&c).expect("新形态上 v29 守卫应跳过");
}

/// 数据损坏显式化：note JSON 列被手工改坏 → 读面明确报错
/// （解析失败映射 `CoreError::Invalid`——`from_sql_conv` 包装，
/// 经 rusqlite FromSqlConversionFailure 上抛；错误链含定位信息）。
#[tokio::test]
async fn handoff_corrupt_note_json_fails_loudly() {
    let f = tempfile::NamedTempFile::new().unwrap();
    let s = SqliteStore::open(f.path()).unwrap();
    let h = s
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: Some("bob".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .unwrap();
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "UPDATE handoffs SET note = '{bad json' WHERE id = ?1",
            params![h.id],
        )
        .unwrap();
    }
    let err = s.get_handoff(&h.id).unwrap_err();
    let chain = format!("{err:#}");
    assert!(
        chain.contains("bad note json"),
        "损坏 note 应显式报错（得 {chain}）"
    );
}

// ---- 提案族（edit/deprecate/apply）----

fn patch_of(body: &str) -> ProposalPatch {
    ProposalPatch {
        title: None,
        body: Some(body.to_string()),
        tags: None,
        confidence: None,
    }
}

/// active semantic 记忆夹具（提案目标行）。
fn active_memory(s: &SqliteStore, scope: &str) -> Memory {
    s.add_memory(&NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: None,
        body: "原始正文至少十个字符以上".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .unwrap()
}

/// propose edit 成功形态：提案行 pending / 继承 type+scope+title /
/// body 换新 / sources 恰一根 lt:edit: 指针；目标行零改动。
#[test]
fn propose_edit_creates_pending_linked_row() {
    let st = tmp_store();
    let t = st
        .add_memory(&NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:u1".into(),
            title: Some("原题".into()),
            body: "原始正文至少十个字符以上".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec!["a".into()],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .unwrap();
    let p = st
        .propose_memory_edit(&t.id, &patch_of("提案正文也至少十个字符"))
        .unwrap();
    assert_eq!(p.status, MemoryStatus::Pending);
    assert_eq!(p.type_, MemoryType::Semantic);
    assert_eq!(p.scope, "personal:u1");
    assert_eq!(p.title.as_deref(), Some("原题"));
    assert_eq!(p.body, "提案正文也至少十个字符");
    assert_eq!(
        p.sources,
        vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)]
    );
    let after = st.get_memory_quiet(&t.id).unwrap().unwrap();
    assert_eq!(after.body, "原始正文至少十个字符以上", "目标行评审期零改动");
}

/// 校验矩阵：缺目标 NotFound；目标非 active IllegalTransition；
/// 目标是提案行 Invalid；全空 patch Invalid；单开提案互斥 Invalid
///（edit 与 deprecate 互斥同证）；semantic body <10 字符 Invalid。
#[test]
fn propose_edit_validation_matrix() {
    let st = tmp_store();
    let t = active_memory(&st, "personal:u1");
    assert!(
        matches!(
            st.propose_memory_edit("01NOPE", &patch_of("x 至少十个字符哦")),
            Err(e) if matches!(e.downcast_ref::<CoreError>(),
                Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
        ),
        "缺目标 NotFound"
    );
    let pend = st
        .add_memory(&NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:u1".into(),
            title: None,
            body: "待审行".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .unwrap();
    assert!(
        matches!(
            st.propose_memory_edit(&pend.id, &patch_of("x 至少十个字符哦")),
            Err(e) if matches!(e.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_)))
        ),
        "目标非 active 拒"
    );
    assert!(
        st.propose_memory_edit(&t.id, &ProposalPatch::default())
            .is_err(),
        "全空 patch 拒"
    );
    assert!(
        st.propose_memory_edit(&t.id, &patch_of("短")).is_err(),
        "semantic <10 chars 拒"
    );
    let p1 = st
        .propose_memory_edit(&t.id, &patch_of("第一版提案正文十個字以上哦"))
        .unwrap();
    assert!(
        st.propose_memory_edit(&t.id, &patch_of("第二版提案正文十個字以上哦"))
            .is_err(),
        "单开提案互斥"
    );
    assert!(
        st.propose_memory_deprecation(&t.id, "也想废弃").is_err(),
        "deprecate 与 edit 同锁互斥"
    );
    // 驳回后可再提案
    st.set_status(&p1.id, MemoryStatus::Archived, "human:t", "驳回", None)
        .unwrap();
    assert!(
        st.propose_memory_edit(&t.id, &patch_of("驳回后新提案十个字以上"))
            .is_ok()
    );
}

/// 目标 archived：propose 与 apply 双拒（IllegalTransition）。
#[test]
fn archived_target_rejected_on_propose_and_apply() {
    let st = tmp_store();
    let t = active_memory(&st, "personal:u1");
    st.set_status(&t.id, MemoryStatus::Archived, "human:t", "归档", None)
        .unwrap();
    assert!(
        matches!(
            st.propose_memory_edit(&t.id, &patch_of("对归档行提案十个字以上")),
            Err(e) if matches!(e.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_)))
        ),
        "archived 目标 propose 拒"
    );
    // 先提案后归档 → apply 拒且提案行不动
    let t2 = active_memory(&st, "personal:u1");
    let p = st
        .propose_memory_edit(&t2.id, &patch_of("先提案后归档十个字以上"))
        .unwrap();
    st.set_status(&t2.id, MemoryStatus::Archived, "human:t", "归档", None)
        .unwrap();
    assert!(
        matches!(
            st.apply_memory_proposal(&p.id, "human:t", "批准", None, None),
            Err(e) if matches!(e.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_)))
        ),
        "archived 目标 apply 拒"
    );
    assert_eq!(
        st.get_memory_quiet(&p.id).unwrap().unwrap().status,
        MemoryStatus::Pending,
        "提案行不动"
    );
}

/// 提案行不可嵌套提案（目标 sources 含 lt:edit:/lt:deprecate: → Invalid）。
#[test]
fn cannot_propose_on_proposal_row() {
    let st = tmp_store();
    let t = active_memory(&st, "personal:u1");
    let p = st
        .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
        .unwrap();
    assert!(
        st.propose_memory_edit(&p.id, &patch_of("对提案行提案十个字以上"))
            .is_err()
    );
    assert!(
        st.propose_memory_deprecation(&p.id, "对提案行废弃")
            .is_err()
    );
}

/// apply edit：目标行版本链 +1（reason=传参）、内容四字段落、sources
/// 保目标自带（不带提案指针）、提案行归档且归档快照 reason="proposal applied"。
#[test]
fn apply_edit_updates_target_and_archives_proposal() {
    let st = tmp_store();
    let t = st
        .add_memory(&NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:u1".into(),
            title: None,
            body: "原始正文至少十个字符以上".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec!["old".into()],
            sources: vec!["lt:file:x.md".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .unwrap();
    let p = st
        .propose_memory_edit(
            &t.id,
            &ProposalPatch {
                title: Some("新题".into()),
                body: Some("提案正文也是十个字以上".into()),
                tags: Some(vec!["new".into()]),
                confidence: Some(0.9),
            },
        )
        .unwrap();
    let updated = st
        .apply_memory_proposal(
            &p.id,
            "human:rev",
            lingtai_types::reasons::EDIT_PROPOSAL_APPLY,
            None,
            None,
        )
        .unwrap();
    assert_eq!(updated.id, t.id);
    assert_eq!(updated.status, MemoryStatus::Active);
    assert_eq!(updated.body, "提案正文也是十个字以上");
    assert_eq!(updated.title.as_deref(), Some("新题"));
    assert_eq!(updated.tags, vec!["new".to_string()]);
    assert_eq!(updated.confidence, 0.9);
    assert_eq!(
        updated.sources,
        vec!["lt:file:x.md".to_string()],
        "sources 保目标自带"
    );
    let vs = st.list_versions(&t.id).unwrap();
    assert_eq!(vs.len(), 1);
    assert_eq!(vs[0].1, "human:rev");
    let pv = st.list_versions(&p.id).unwrap();
    assert_eq!(pv.len(), 1);
    assert_eq!(
        pv[0].2.as_deref(),
        Some("proposal applied"),
        "提案行归档快照"
    );
    assert_eq!(
        st.get_memory_quiet(&p.id).unwrap().unwrap().status,
        MemoryStatus::Archived
    );
}

/// apply deprecate：目标置 conflict（软失效）+ 提案行归档；目标内容不变。
#[test]
fn apply_deprecate_sets_conflict() {
    let st = tmp_store();
    let t = active_memory(&st, "personal:u1");
    let p = st
        .propose_memory_deprecation(&t.id, "这条过时了：新版本已上线替代")
        .unwrap();
    assert_eq!(
        p.type_,
        MemoryType::Feedback,
        "deprecate 提案 type=feedback"
    );
    assert!(p.body.contains("过时了"));
    assert_eq!(p.sources, vec![format!("lt:deprecate:{}", t.id)]);
    let updated = st
        .apply_memory_proposal(
            &p.id,
            "human:rev",
            lingtai_types::reasons::DEPRECATE_PROPOSAL_APPLY,
            None,
            None,
        )
        .unwrap();
    assert_eq!(updated.status, MemoryStatus::Conflict);
    assert_eq!(updated.body, "原始正文至少十个字符以上", "内容不变");
    assert_eq!(
        st.get_memory_quiet(&p.id).unwrap().unwrap().status,
        MemoryStatus::Archived
    );
}

/// apply 防御：提案行非 pending / 无指针行 / 目标缺失 → 拒。
#[test]
fn apply_rejects_non_pending_pointerless_and_missing() {
    let st = tmp_store();
    let t = active_memory(&st, "personal:u1");
    assert!(
        matches!(
            st.apply_memory_proposal(&t.id, "h", "r", None, None),
            Err(e) if matches!(e.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_)))
        ),
        "无指针普通行拒"
    );
    assert!(
        matches!(
            st.apply_memory_proposal("01NOPE", "h", "r", None, None),
            Err(e) if matches!(e.downcast_ref::<CoreError>(),
                Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
        ),
        "提案缺失 NotFound"
    );
    let p = st
        .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
        .unwrap();
    st.apply_memory_proposal(&p.id, "h", "r", None, None)
        .unwrap();
    assert!(
        matches!(
            st.apply_memory_proposal(&p.id, "h", "r", None, None),
            Err(e) if matches!(e.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_)))
        ),
        "已归档提案重放拒"
    );
}
