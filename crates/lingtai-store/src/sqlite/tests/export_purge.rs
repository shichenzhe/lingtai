//! export_user_data 导出投影 + purge 分层抹除/保留清理
use super::transcripts::{edges_touching, nt, nt_owner, seed_edge};
use super::*;

// ---- export_user_data——per-user 导出投影 ----

/// 导出投影：personal 判主收**全 status**
/// （active/pending/conflict/archived 四态各一）+ 冒号子树；他人
/// （u2 / 前缀边界 u11——裸前缀会把 `personal:u11` 误收）与共享
/// scope（team:/project:）零混入；transcripts owner 等值恰一行；
/// 空用户空 bundle。与 pg.rs harness 同族用例逐断言等价。
#[test]
fn export_user_data_personal_all_statuses_and_owner_filter() {
    let s = tmp_store();
    // u1 四态 + 子树 scope（三段子 scope 归首段 owner）
    let mem = |body: &str, status: MemoryStatus, scope: &str| {
        let mut m = nm(body);
        m.status = status;
        m.scope = scope.into();
        m
    };
    let m_active = s
        .add_memory(&mem("u1 active", MemoryStatus::Active, "personal:u1"))
        .unwrap();
    let m_pending = s
        .add_memory(&mem("u1 pending", MemoryStatus::Pending, "personal:u1"))
        .unwrap();
    let m_conflict = s
        .add_memory(&mem("u1 conflict", MemoryStatus::Conflict, "personal:u1"))
        .unwrap();
    let m_archived = s
        .add_memory(&mem("u1 archived", MemoryStatus::Archived, "personal:u1"))
        .unwrap();
    let m_subtree = s
        .add_memory(&mem("u1 子树", MemoryStatus::Active, "personal:u1:proj"))
        .unwrap();
    // 他人与共享：零混入面（u11 锁前缀-冒号边界）
    s.add_memory(&mem("u2 私有", MemoryStatus::Active, "personal:u2"))
        .unwrap();
    s.add_memory(&mem("前缀边界他人", MemoryStatus::Active, "personal:u11"))
        .unwrap();
    s.add_memory(&mem("团队共享", MemoryStatus::Active, "team:eng"))
        .unwrap();
    s.add_memory(&mem("项目共享", MemoryStatus::Active, "project:lingtai"))
        .unwrap();
    // transcripts：u1/u2 各一（owner 已区分 upsert 键，session 再显式区分）
    s.upsert_transcript_tristate(&nt_owner("u1", "s-u1", "u1 会话内容"), None)
        .unwrap();
    s.upsert_transcript_tristate(&nt_owner("u2", "s-u2", "u2 会话内容"), None)
        .unwrap();

    let bundle = s.export_user_data("u1").unwrap();
    let mut got: Vec<&str> = bundle.memories.iter().map(|m| m.id.as_str()).collect();
    got.sort_unstable();
    let mut want = vec![
        m_active.id.as_str(),
        m_pending.id.as_str(),
        m_conflict.id.as_str(),
        m_archived.id.as_str(),
        m_subtree.id.as_str(),
    ];
    want.sort_unstable();
    assert_eq!(
        got, want,
        "恰收四态 + 子树 5 行（他人/共享/前缀边界零混入）"
    );
    assert!(
        bundle
            .memories
            .iter()
            .all(|m| m.scope == "personal:u1" || m.scope == "personal:u1:proj"),
        "幸存行 scope 全在 personal:u1 根/子树"
    );
    for st in [
        MemoryStatus::Active,
        MemoryStatus::Pending,
        MemoryStatus::Conflict,
        MemoryStatus::Archived,
    ] {
        assert!(
            bundle.memories.iter().any(|m| m.status == st),
            "全 status 口径：{st:?} 在列（数据主体有权拿到全部）"
        );
    }
    assert_eq!(bundle.transcripts.len(), 1, "transcripts 恰 owner=u1 一行");
    assert_eq!(bundle.transcripts[0].owner, "u1");
    assert_eq!(bundle.transcripts[0].content, "u1 会话内容");

    // 空用户 → 空 bundle（用户存在性 404 在 serve 面，DAO 不判）
    let empty = s.export_user_data("nobody").unwrap();
    assert!(
        empty.memories.is_empty() && empty.transcripts.is_empty(),
        "空用户 = 空 bundle（两 vec 均空，不报错）"
    );
}

// ---- purge_user_data——分层抹除 + 匿名化 + tombstone ----

/// 夹具：指定 scope/status 的记忆入参。
fn purge_mem(body: &str, status: MemoryStatus, scope: &str) -> NewMemory {
    let mut m = nm(body);
    m.status = status;
    m.scope = scope.into();
    m
}

/// 夹具：给在场记忆追加一版快照（版本行 actor = 入参——update 的
/// 快照语义：actor 是操作者）。
fn purge_version(s: &SqliteStore, id: &str, scope: &str, actor: &str) {
    let m = purge_mem("追加版本后的新行", MemoryStatus::Active, scope);
    s.update_memory(id, &m, actor, "purge-test").unwrap();
}

/// 夹具：最小交接单（note 四键齐形态、其余 JSON 列空数组、无父单）。
fn purge_handoff(from: &str, to: &str) -> NewHandoff {
    NewHandoff {
        from_user: from.into(),
        from_machine: None,
        from_agent: None,
        to_user: Some(to.into()),
        to_team: None,
        to_machine: None,
        to_agent: None,
        note: serde_json::json!({
            "state": "purge 测试交接",
            "decisions": [],
            "next_steps": [],
            "pitfalls": [],
        }),
        docs: serde_json::json!([]),
        memory_snapshots: serde_json::json!([]),
        session_refs: serde_json::json!([]),
        parent_handoff_id: None,
    }
}

/// memories 档：personal:<u1> 行/versions/
/// vectors 零残留（FK 序验证）；触碰 u1 记忆的边零残留、他人间边保留；
/// 图谱 personal 清（判主同谓词——子树同删）、`team:t` 图谱与记忆行数
/// 不变（正面锁）；transcripts 不动（两档边界）；
/// users/user_tokens 行不动；幸存共享记忆版本链匿名化；
/// tombstone counts 与实删数一致、actor=operator；purge 后常规读写
/// 不炸。与 pg.rs harness 同族用例逐断言等价。
#[test]
fn purge_user_data_memories_scope_fk_order_and_shared_intact() {
    let s = tmp_store();
    // u1：active 两条（存量边端点）+ 子树 conflict（三段归首段
    // owner）——共 3 行；子树行不作边端点
    let m1 = s
        .add_memory(&purge_mem("u1 主行", MemoryStatus::Active, "personal:u1"))
        .unwrap();
    let m2 = s
        .add_memory(&purge_mem("u1 次行", MemoryStatus::Active, "personal:u1"))
        .unwrap();
    let m3 = s
        .add_memory(&purge_mem(
            "u1 子树冲突",
            MemoryStatus::Conflict,
            "personal:u1:proj",
        ))
        .unwrap();
    // 前缀边界他人：personal:u11 不误收（substr+冒号判主）
    let m11 = s
        .add_memory(&purge_mem("u11 边界", MemoryStatus::Active, "personal:u11"))
        .unwrap();
    // u2 两条（他人间边端点）
    let m4 = s
        .add_memory(&purge_mem("u2 甲", MemoryStatus::Active, "personal:u2"))
        .unwrap();
    let m5 = s
        .add_memory(&purge_mem("u2 乙", MemoryStatus::Active, "personal:u2"))
        .unwrap();
    // team 两条（共享资产 + 幸存版本链宿主）
    let t1 = s
        .add_memory(&purge_mem("团队一", MemoryStatus::Active, "team:t"))
        .unwrap();
    let t2 = s
        .add_memory(&purge_mem("团队二", MemoryStatus::Active, "team:t"))
        .unwrap();
    // 版本链：u1 个人行 1 条（随删）+ team 幸存行 1 条（actor=human:u1
    // → 匿名化）+ u2 行 1 条（他人不动）
    purge_version(&s, &m1.id, "personal:u1", "human:u1");
    purge_version(&s, &t1.id, "team:t", "human:u1");
    purge_version(&s, &m4.id, "personal:u2", "human:u2");
    // 向量：u1 两条 + team 一条
    s.upsert_vector(&m1.id, 2, &[0.1, 0.9]).unwrap();
    s.upsert_vector(&m3.id, 2, &[0.2, 0.8]).unwrap();
    s.upsert_vector(&t1.id, 2, &[0.3, 0.7]).unwrap();
    // 边：u1 内 1 条（随删）+ u2 间 1 条（保留）+ team 1 条（保留）
    seed_edge(&s, &m1.id, &m2.id);
    seed_edge(&s, &m4.id, &m5.id);
    seed_edge(&s, &t1.id, &t2.id);
    // 图谱：personal:u1 两实体一关系（随删）+ team:t 两实体一关系（保留）
    let e1 = s.upsert_entity("张三", "personal:u1", None).unwrap();
    let e2 = s.upsert_entity("李四", "personal:u1", None).unwrap();
    s.insert_relation(&e1, &e2, "协作", &m1.id, "personal:u1")
        .unwrap();
    let e3 = s.upsert_entity("王五", "team:t", None).unwrap();
    let e4 = s.upsert_entity("赵六", "team:t", None).unwrap();
    s.insert_relation(&e3, &e4, "汇报", &t1.id, "team:t")
        .unwrap();
    // transcripts：u1/u2 各一（memories 档不动）
    s.upsert_transcript_tristate(&nt_owner("u1", "s-u1", "u1 会话"), None)
        .unwrap();
    s.upsert_transcript_tristate(&nt_owner("u2", "s-u2", "u2 会话"), None)
        .unwrap();
    // events：user.created（actor=u1，actor+payload 双改）/ user.created
    // （actor=admin 但 payload.username=u1——payload 键判主的改写面）/
    // memory.feedback（payload.memory_id 不动）/ 他人事件（不动）
    s.append_event(&NewEvent {
        kind: "user.created".into(),
        actor: "human:u1".into(),
        payload: serde_json::json!({ "username": "u1" }),
    })
    .unwrap();
    s.append_event(&NewEvent {
        kind: "user.created".into(),
        actor: "human:admin".into(),
        payload: serde_json::json!({ "username": "u1", "is_admin": false }),
    })
    .unwrap();
    s.append_event(&NewEvent {
        kind: "memory.feedback".into(),
        actor: "human:u1".into(),
        payload: serde_json::json!({ "memory_id": t1.id, "signal": "adopted" }),
    })
    .unwrap();
    s.append_event(&NewEvent {
        kind: "user.created".into(),
        actor: "human:u2".into(),
        payload: serde_json::json!({ "username": "u2" }),
    })
    .unwrap();
    // 登录失败两种 payload 形态：错口令行带 username（随抹除改写；actor =
    // anonymous 不是该用户，不动）；无效 token 行不带该键（跳过）
    s.append_event(&NewEvent {
        kind: "user.login_failed".into(),
        actor: "anonymous".into(),
        payload: serde_json::json!({
            "reason": "invalid_credentials",
            "username": "u1",
            "ip": "10.0.0.1",
            "face": "rest",
            "blocked_by": [],
        }),
    })
    .unwrap();
    // 别人的错口令行：整行原样（ip 只删被抹除者的）
    s.append_event(&NewEvent {
        kind: "user.login_failed".into(),
        actor: "anonymous".into(),
        payload: serde_json::json!({
            "reason": "invalid_credentials",
            "username": "u2",
            "ip": "10.0.0.2",
            "face": "form",
            "blocked_by": [],
        }),
    })
    .unwrap();
    // 被抹除者自己是操作者、动的是别人（管理员禁用用户那一类事件）：actor
    // 改写，payload.username 是别人的——不动
    s.append_event(&NewEvent {
        kind: "user.disabled".into(),
        actor: "human:u1".into(),
        payload: serde_json::json!({ "username": "u2" }),
    })
    .unwrap();
    s.append_event(&NewEvent {
        kind: "user.login_failed".into(),
        actor: "anonymous".into(),
        payload: serde_json::json!({
            "reason": "invalid_token",
            "count": 3,
            "token_fingerprint": "abcd",
        }),
    })
    .unwrap();
    // users/user_tokens 在场（purge 不动）
    s.create_user("u1", &"a".repeat(64), false, None).unwrap();
    s.create_user("u2", &"b".repeat(64), false, None).unwrap();

    let counts = s
        .purge_user_data("u1", PurgeScope::Memories, "human:admin")
        .unwrap();
    assert_eq!(
        counts,
        PurgeCounts {
            memories: 3,
            versions: 1,
            vectors: 2,
            edges: 1,
            entities: 2,
            entity_relations: 1,
            entity_aliases: 0,
            transcripts: 0,
            handoffs: 0,
            events_anonymized: 5,
            surviving_versions_anonymized: 1,
        },
        "counts 与实删数一致（events 5 = actor 改写 3 + payload 键改写 2）"
    );

    // 残留：personal 子树零残留（含子树/冲突行）；u11/u2/team 不动
    let bundle = s.export_user_data("u1").unwrap();
    assert!(bundle.memories.is_empty(), "personal:<u1> 记忆零残留");
    assert_eq!(bundle.transcripts.len(), 1, "memories 档不动 transcripts");
    assert_eq!(
        s.export_user_data("u2").unwrap().memories.len(),
        2,
        "他人记忆不动"
    );
    assert!(
        s.get_memory_quiet(&m11.id).unwrap().is_some(),
        "前缀边界 personal:u11 不误删"
    );
    assert!(s.get_memory_quiet(&t1.id).unwrap().is_some());
    assert!(s.get_memory_quiet(&t2.id).unwrap().is_some());
    // 版本链：u1 行零残留；幸存行匿名化；他人不动
    assert!(s.list_versions(&m1.id).unwrap().is_empty());
    assert!(s.list_versions(&m2.id).unwrap().is_empty());
    assert!(s.list_versions(&m3.id).unwrap().is_empty());
    let tv = s.list_versions(&t1.id).unwrap();
    assert_eq!(tv.len(), 1);
    assert_eq!(
        tv[0].1, "human:purged:bb82030d",
        "幸存版本链 actor 匿名化（sha256(u1)[..8] = bb82030d）"
    );
    assert_eq!(
        s.list_versions(&m4.id).unwrap()[0].1,
        "human:u2",
        "他人版本链不动"
    );
    // 向量：u1 零残留、team 保留
    let vids: Vec<String> = s
        .get_all_vectors()
        .unwrap()
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    assert!(
        !vids.contains(&m1.id) && !vids.contains(&m3.id),
        "u1 向量零残留"
    );
    assert!(vids.contains(&t1.id), "team 向量保留");
    // 边：触达 u1 记忆零残留；他人/team 边保留
    for id in [&m1.id, &m2.id] {
        assert_eq!(edges_touching(&s, id), 0, "触达 u1 记忆的边零残留");
    }
    assert_eq!(edges_touching(&s, &m4.id), 1, "他人间边保留");
    assert_eq!(edges_touching(&s, &t1.id), 1, "team 边保留");
    // 图谱：personal 清、team 不动（正面锁）
    assert!(s.entities_for("personal:u1", None).unwrap().is_empty());
    assert!(
        s.relations_from_entities("personal:u1", &[e1.clone(), e2.clone()], 1)
            .unwrap()
            .is_empty(),
        "personal:<u1> entity_relations 零残留"
    );
    assert_eq!(s.entities_for("team:t", None).unwrap().len(), 2);
    assert_eq!(
        s.relations_from_entities("team:t", &[e3.clone(), e4.clone()], 1)
            .unwrap()
            .len(),
        1,
        "team:t 图谱不动"
    );
    // events 匿名化读回
    let created = s.list_events_by_kind("user.created", 10).unwrap();
    let u1_rows: Vec<_> = created
        .iter()
        .filter(|e| {
            e.payload.get("username").and_then(|v| v.as_str()) == Some("human:purged:bb82030d")
        })
        .collect();
    assert_eq!(
        u1_rows.len(),
        2,
        "u1 的 user.created 两行 payload.username 均改 purged 形态"
    );
    assert!(
        u1_rows.iter().any(|e| e.actor == "human:purged:bb82030d"),
        "actor=human:u1 行 actor 同改"
    );
    assert!(
        u1_rows.iter().any(|e| e.actor == "human:admin"),
        "actor=human:admin 行 actor 不动（payload.username 键判主）"
    );
    let admin_row = u1_rows
        .iter()
        .find(|e| e.actor == "human:admin")
        .expect("payload 带 is_admin 的行在场");
    assert_eq!(
        admin_row.payload.get("is_admin"),
        Some(&serde_json::json!(false)),
        "白名单改写只动 username 键（其余键原样）"
    );
    let failed = s.list_events_by_kind("user.login_failed", 10).unwrap();
    let cred = failed
        .iter()
        .find(|e| e.payload["username"] == "human:purged:bb82030d")
        .expect("被抹除者的错口令登录失败行在场");
    assert_eq!(
        cred.payload["username"], "human:purged:bb82030d",
        "user.login_failed 错口令行的 username 随抹除改写"
    );
    assert_eq!(cred.actor, "anonymous", "actor 不是该用户——不动");
    assert!(
        cred.payload.get("ip").is_none(),
        "user.login_failed 错口令行的 ip 键随抹除删除（客户端地址是个人数据）"
    );
    assert_eq!(
        cred.payload["reason"], "purged",
        "白名单行的 reason 键随抹除改占位（服务端枚举也是关于被抹除者的处置记录）"
    );
    assert_eq!(
        cred.payload["face"], "rest",
        "除 username/ip/reason 外的键原样"
    );
    assert_eq!(
        cred.payload["blocked_by"],
        serde_json::json!([]),
        "数组键原样"
    );
    let other = failed
        .iter()
        .find(|e| e.payload["username"] == "u2")
        .expect("别人的错口令登录失败行在场");
    assert_eq!(
        other.payload,
        serde_json::json!({
            "reason": "invalid_credentials",
            "username": "u2",
            "ip": "10.0.0.2",
            "face": "form",
            "blocked_by": [],
        }),
        "别人的错口令行整行原样：username 与 ip 都不是被抹除者的"
    );
    let token = failed
        .iter()
        .find(|e| e.payload["reason"] == "invalid_token")
        .expect("无效 token 登录失败行在场");
    assert_eq!(token.payload["count"], 3, "不带 username 键的行不被改写");
    assert!(
        token.payload.get("username").is_none(),
        "不带 username 键的行没有被补上 username"
    );
    // 被抹除者自己是操作者、动的是别人：actor 改写，payload.username 不动
    let disabled = s.list_events_by_kind("user.disabled", 10).unwrap();
    assert_eq!(disabled.len(), 1);
    assert_eq!(
        disabled[0].actor, "human:purged:bb82030d",
        "actor 是被抹除者——改写"
    );
    assert_eq!(
        disabled[0].payload,
        serde_json::json!({ "username": "u2" }),
        "payload.username 是别人——整份 payload 不动"
    );
    let fb = s.list_events_by_kind("memory.feedback", 10).unwrap();
    assert_eq!(fb.len(), 1);
    assert_eq!(fb[0].actor, "human:purged:bb82030d");
    assert_eq!(
        fb[0].payload.get("memory_id").and_then(|v| v.as_str()),
        Some(t1.id.as_str()),
        "memory.feedback payload.memory_id 不动（非白名单 kind）"
    );
    assert_eq!(
        created.iter().filter(|e| e.actor == "human:u2").count(),
        1,
        "他人事件不动"
    );
    // tombstone：counts 与返回值同源、actor=operator、hash 形态
    let ts = s.list_events_by_kind("user.purged", 10).unwrap();
    assert_eq!(ts.len(), 1);
    assert_eq!(ts[0].actor, "human:admin", "tombstone actor = 操作超管");
    assert_eq!(
        ts[0].payload.get("scope"),
        Some(&serde_json::json!("memories"))
    );
    assert_eq!(
        ts[0].payload.get("username_purged"),
        Some(&serde_json::json!("human:purged:bb82030d"))
    );
    assert_eq!(
        ts[0].payload.get("counts"),
        Some(&serde_json::json!({
            "memories": 3, "versions": 1, "vectors": 2, "edges": 1,
            "entities": 2, "entity_relations": 1, "entity_aliases": 0,
            "transcripts": 0, "handoffs": 0,
            "events_anonymized": 5, "surviving_versions_anonymized": 1,
        })),
        "tombstone counts 十一键与实删数一致（entity_aliases 增）"
    );
    // FK 序验证：purge 后常规读写不炸（issue_token/find_user_by_token_hash
    // 照常 + 新记忆/版本快照照常）
    let _tid = s
        .issue_token("u2", &"e".repeat(64), "post-purge", None)
        .unwrap();
    let u = s.find_user_by_token_hash(&"e".repeat(64)).unwrap().unwrap();
    assert_eq!(u.username, "u2");
    let fresh = s
        .add_memory(&purge_mem("purge 后新写", MemoryStatus::Active, "team:t"))
        .unwrap();
    purge_version(&s, &fresh.id, "team:t", "human:admin");
    assert_eq!(s.list_versions(&fresh.id).unwrap().len(), 1);
    // u1 的 users/user_tokens 行原样
    assert!(s.get_user("u1").unwrap().is_some());
    assert_eq!(s.list_tokens("u1").unwrap().len(), 1);
    assert!(
        s.find_user_by_token_hash(&"a".repeat(64))
            .unwrap()
            .is_some()
    );
}

// ---- transcripts 保留清理（tombstone 化 + 两档豁免）----

/// 测试夹具：直改 transcripts.at（存储层墙钟不可注入，测试经直 SQL
/// 写目标时刻——Z 纳秒归一形态与生产同形）。
fn set_transcript_at(s: &SqliteStore, id: &str, at: &str) {
    let c = s.inner.conn.lock().unwrap();
    c.execute(
        "UPDATE transcripts SET at = ?1 WHERE id = ?2",
        rusqlite::params![at, id],
    )
    .unwrap();
}

/// 清理语义总测：过期行 tombstone 化（content
/// 清空、元数据留驻、purged_at 落时刻）；被 active 记忆 `lt:t:` 指针
/// 引用豁免（**双形态**：旧行 id 指针 + 内容寻址
/// session_id 指针——eval h 臂读数污染案的回归锁）；dream 水位未追
/// 豁免；未到期不动；幂等重跑恒 0；list 默认滤 purged /
/// include_purged 可见；unprocessed 排除。
#[test]
fn purge_expired_transcripts_semantics() {
    let s = tmp_store();
    // 造行序 = ULID 单调序：normal → cc → refd → unenc → recent
    // 造行序 = ULID 时序：2ms 间隔确保时间戳递增（同毫秒内字典序
    // 非确定——水位比较依赖 id 序 = 生成序，PG 版同款 sleep）
    let r_normal = s
        .upsert_transcript_tristate(&nt("s-normal", "正常过期"), None)
        .unwrap()
        .record;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let r_cc = s
        .upsert_transcript_tristate(&nt("s-cc", "新代指针引用豁免"), None)
        .unwrap()
        .record;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let r_refd = s
        .upsert_transcript_tristate(&nt("s-refd", "被引用豁免"), None)
        .unwrap()
        .record;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let r_unenc = s
        .upsert_transcript_tristate(&nt("s-unenc", "未提炼豁免"), None)
        .unwrap()
        .record;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let r_recent = s
        .upsert_transcript_tristate(&nt("s-recent", "未到期"), None)
        .unwrap()
        .record;
    let old = "2026-10-19T00:00:00.000000000Z"; // now-40d（< cutoff）
    let fresh = "2026-11-25T00:00:00.000000000Z"; // now-3d（> cutoff）
    for (r, at) in [
        (&r_normal, old),
        (&r_cc, old),
        (&r_refd, old),
        (&r_unenc, old),
        (&r_recent, fresh),
    ] {
        set_transcript_at(&s, &r.id, at);
    }
    // 水位 = r_refd.id：normal/cc/refd 已提炼；unenc/recent 未提炼（豁免）
    s.set_dream_state("enc:o:default", &r_refd.id).unwrap();
    // active 记忆引用 r_refd（旧行 id 指针——LIKE 锚定可判定面）
    let mut m = purge_mem("引用宿主", MemoryStatus::Active, "personal:default");
    m.sources = vec![format!("lt:t:mac1:20261019:{}", r_refd.id)];
    s.add_memory(&m).unwrap();
    // active 记忆引用 r_cc（内容寻址指针 `lt:t:<session_id>:<hash>`
    // ——内容寻址形态也须豁免，否则段被清、指针回溯只剩 purged 占位）
    let mut m_cc = purge_mem("新代指针宿主", MemoryStatus::Active, "personal:default");
    m_cc.sources = vec![format!("lt:t:mac1:s-cc:{}", "ab".repeat(8))];
    s.add_memory(&m_cc).unwrap();

    let now = "2026-11-28T12:00:00.000000000Z";
    let n = s
        .purge_expired_transcripts_ids(30, 100, now, "default")
        .unwrap()
        .len();
    assert_eq!(n, 1, "仅 normal 过期且无豁免");

    let purged = s.get_transcript(&r_normal.id).unwrap().unwrap();
    assert_eq!(purged.content, "", "content 清空");
    assert!(purged.purged_at.is_some(), "purged_at 落时刻");
    assert_eq!(purged.machine, "mac1", "元数据留驻");
    assert_eq!(purged.owner, "default");
    for r in [&r_cc, &r_refd, &r_unenc, &r_recent] {
        let row = s.get_transcript(&r.id).unwrap().unwrap();
        assert!(row.purged_at.is_none(), "{} 不应被清理", r.id);
        assert!(!row.content.is_empty(), "{} 原文应保留", r.id);
    }
    // 幂等：tombstone 行不再入候选
    assert_eq!(
        s.purge_expired_transcripts_ids(30, 100, now, "default")
            .unwrap()
            .len(),
        0
    );

    // list 默认滤 purged；include_purged 可见（摘要带 purged_at）
    let listed = s
        .list_transcripts(&TranscriptFilter::default(), 10, 0)
        .unwrap();
    assert_eq!(listed.len(), 4);
    assert!(listed.iter().all(|t| t.id != r_normal.id));
    let f = TranscriptFilter {
        include_purged: true,
        ..TranscriptFilter::default()
    };
    let listed = s.list_transcripts(&f, 10, 0).unwrap();
    assert_eq!(listed.len(), 5);
    assert!(
        listed
            .iter()
            .any(|t| t.id == r_normal.id && t.purged_at.is_some()),
        "include_purged 面应见 tombstone 行及 purged_at"
    );

    // unprocessed 排除 purged（dream 不再提炼过期行）
    let un = s.unprocessed_transcripts(None, 100, false).unwrap();
    assert!(
        un.iter().all(|t| t.id != r_normal.id),
        "purged 行不得再入 encode 候选"
    );

    // count 与 purge 同口径（预警面）：此刻仅剩 0（已清）
    assert_eq!(s.count_expired_transcripts(30, now, "default").unwrap(), 0);
}

/// 边界：非 active 引用不豁免（deprecated 记忆的
/// 溯源断链可接受——占位仍在）；无水位 owner 全豁免（从未提炼）；
/// count 与 purge 同口径；batch 分轮收敛。
#[test]
fn purge_expired_transcripts_exemptions_and_batching() {
    let s = tmp_store();
    // owner=bob 无水位：过期也不清（未提炼——水位豁免的 owner 维度）
    let r_bob = s
        .upsert_transcript_tristate(&nt_owner("bob", "s-bob", "他人未提炼"), None)
        .unwrap()
        .record;
    // default 的过期行：被 archived（非 active）记忆引用（不豁免）
    let r_dep = s
        .upsert_transcript_tristate(&nt("s-dep", "非 active 引用"), None)
        .unwrap()
        .record;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let r_bare = s
        .upsert_transcript_tristate(&nt("s-bare", "无引用"), None)
        .unwrap()
        .record;
    let old = "2026-10-19T00:00:00.000000000Z";
    for r in [&r_bob, &r_dep, &r_bare] {
        set_transcript_at(&s, &r.id, old);
    }
    // 水位盖过 default 全部行（已提炼——排除水位豁免干扰）
    s.set_dream_state("enc:o:default", &r_bare.id).unwrap();
    let mut m = purge_mem("弃用引用", MemoryStatus::Archived, "personal:default");
    m.sources = vec![format!("lt:t:mac1:20261019:{}", r_dep.id)];
    s.add_memory(&m).unwrap();

    let now = "2026-11-28T12:00:00.000000000Z";
    // 预警口径：bob 豁免不计；dep/bare 各计 1
    assert_eq!(s.count_expired_transcripts(30, now, "default").unwrap(), 2);
    // batch=1 分轮：两轮各清 1，第三轮 0（收敛）
    assert_eq!(
        s.purge_expired_transcripts_ids(30, 1, now, "default")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        s.purge_expired_transcripts_ids(30, 1, now, "default")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        s.purge_expired_transcripts_ids(30, 1, now, "default")
            .unwrap()
            .len(),
        0
    );
    // bob 行未动（无水位全豁免）
    let row = s.get_transcript(&r_bob.id).unwrap().unwrap();
    assert!(row.purged_at.is_none() && !row.content.is_empty());
    // dep 被清（非 active 引用不豁免）
    let row = s.get_transcript(&r_dep.id).unwrap().unwrap();
    assert!(row.purged_at.is_some(), "archived（非 active）引用不豁免");
}

/// [`SqliteStore::purge_expired_transcripts_ids`]：返回实际
/// tombstone 化的行 id 集（保留清理的索引联动消费面，
/// [`crate::Lingtai::deindex_transcript`]）；行确已清（content 空 +
/// purged_at 落时刻）；幂等重跑空集。
#[test]
fn purge_expired_transcripts_ids_form() {
    let s = tmp_store();
    // 造行序 = ULID 单调序（2ms 间隔确保 id 序 = 生成序）
    let r1 = s
        .upsert_transcript_tristate(&nt("s-ids-a", "过期甲"), None)
        .unwrap()
        .record;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let r2 = s
        .upsert_transcript_tristate(&nt("s-ids-b", "过期乙"), None)
        .unwrap()
        .record;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let r_new = s
        .upsert_transcript_tristate(&nt("s-ids-new", "未到期"), None)
        .unwrap()
        .record;
    let old = "2026-10-19T00:00:00.000000000Z"; // now-40d（< cutoff）
    let fresh = "2026-11-25T00:00:00.000000000Z"; // now-3d（> cutoff）
    for (r, at) in [(&r1, old), (&r2, old), (&r_new, fresh)] {
        set_transcript_at(&s, &r.id, at);
    }
    // 水位 = r2.id：r1/r2 已提炼；r_new 未提炼（豁免）
    s.set_dream_state("enc:o:default", &r2.id).unwrap();

    let now = "2026-11-28T12:00:00.000000000Z";
    let ids = s
        .purge_expired_transcripts_ids(30, 100, now, "default")
        .unwrap();
    assert_eq!(ids.len(), 2, "仅 r1/r2 过期且无豁免：{ids:?}");
    assert!(ids.contains(&r1.id) && ids.contains(&r2.id), "{ids:?}");
    assert!(!ids.contains(&r_new.id), "未到期不入 id 集：{ids:?}");
    // 行确已 tombstone 化
    for r in [&r1, &r2] {
        let row = s.get_transcript(&r.id).unwrap().unwrap();
        assert_eq!(row.content, "", "{} content 清空", r.id);
        assert!(row.purged_at.is_some(), "{} purged_at 落时刻", r.id);
    }
    // 幂等重跑空集
    assert!(
        s.purge_expired_transcripts_ids(30, 100, now, "default")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        s.purge_expired_transcripts_ids(30, 100, now, "default")
            .unwrap()
            .len(),
        0
    );
}

/// full 档增量：transcripts 恰 owner=u1 清
/// （u2 不动）+ handoffs 双向清（from/to=u1；纯他人交接保留）；幂等
/// 重跑全计数 0、tombstone 再落、已是 purged 形态不重算（值稳定）。
/// 与 pg.rs harness 同族用例逐断言等价。
#[test]

fn purge_user_data_full_scope_transcripts_handoffs_and_idempotent() {
    let s = tmp_store();
    let _m1 = s
        .add_memory(&purge_mem("u1 唯一", MemoryStatus::Active, "personal:u1"))
        .unwrap();
    s.add_memory(&purge_mem("u2 私有", MemoryStatus::Active, "personal:u2"))
        .unwrap();
    let t1 = s
        .add_memory(&purge_mem("团队宿主", MemoryStatus::Active, "team:t"))
        .unwrap();
    purge_version(&s, &t1.id, "team:t", "human:u1");
    s.upsert_transcript_tristate(&nt_owner("u1", "s-u1", "u1 会话"), None)
        .unwrap();
    s.upsert_transcript_tristate(&nt_owner("u2", "s-u2", "u2 会话"), None)
        .unwrap();
    let a1 = s.create_handoff(&purge_handoff("u1", "u2")).unwrap();
    s.create_handoff(&purge_handoff("u2", "u1")).unwrap();
    // 纯他人交接单 b 以被 u1 抹除的 a1 为父（parent 是审计
    // 元数据引用）→ purge 须置空 b 的父引用而非被 FK 卡死
    let mut b_new = purge_handoff("u2", "u3");
    b_new.parent_handoff_id = Some(a1.id.clone());
    let b = s.create_handoff(&b_new).unwrap();
    s.append_event(&NewEvent {
        kind: "user.created".into(),
        actor: "human:u1".into(),
        payload: serde_json::json!({ "username": "u1" }),
    })
    .unwrap();
    s.create_user("u1", &"c".repeat(64), false, None).unwrap();

    let counts = s
        .purge_user_data("u1", PurgeScope::Full, "human:admin")
        .unwrap();
    assert_eq!(
        counts,
        PurgeCounts {
            memories: 1,
            transcripts: 1,
            handoffs: 2,
            events_anonymized: 1,
            surviving_versions_anonymized: 1,
            ..PurgeCounts::default()
        },
        "full 档 = memories 档全部 + transcripts + handoffs（双向）"
    );
    let bundle = s.export_user_data("u1").unwrap();
    assert!(
        bundle.memories.is_empty() && bundle.transcripts.is_empty(),
        "full 档 u1 记忆与转录全清"
    );
    assert_eq!(
        s.export_user_data("u2").unwrap().transcripts.len(),
        1,
        "u2 transcripts 不动"
    );
    let all = s.list_handoffs_all(&[]).unwrap();
    assert_eq!(all.len(), 1, "纯他人交接保留");
    assert_eq!(
        (all[0].from_user.as_str(), all[0].to_user.as_deref()),
        ("u2", Some("u3"))
    );
    assert_eq!(all[0].id, b.id, "幸存交接单 = 引用了被抹除父单的 b");
    assert_eq!(
        all[0].parent_handoff_id, None,
        "幸存交接单的父引用置空（悬空容忍家族），purge 不被 FK 卡死"
    );
    assert!(
        s.list_handoffs("u1", &[], "all", &[]).unwrap().is_empty(),
        "u1 双向交接全清"
    );
    let created = s.list_events_by_kind("user.created", 10).unwrap();
    assert_eq!(
        (
            created[0].actor.as_str(),
            created[0].payload.get("username")
        ),
        (
            "human:purged:bb82030d",
            Some(&serde_json::json!("human:purged:bb82030d"))
        ),
        "actor 与 payload.username 双改"
    );

    // 幂等重跑：全计数 0、tombstone 再落一条、purged 形态不重算（值稳定）
    let again = s
        .purge_user_data("u1", PurgeScope::Full, "human:admin")
        .unwrap();
    assert_eq!(
        again,
        PurgeCounts::default(),
        "幂等重跑对空集操作 = 各计数全 0"
    );
    assert_eq!(
        s.list_events_by_kind("user.purged", 10).unwrap().len(),
        2,
        "幂等重跑 tombstone 再落一条"
    );
    let created2 = s.list_events_by_kind("user.created", 10).unwrap();
    assert_eq!(
        created2[0].actor, "human:purged:bb82030d",
        "已是 purged 形态不重算（幂等重跑后值稳定）"
    );
    assert_eq!(
        created2[0].payload.get("username"),
        Some(&serde_json::json!("human:purged:bb82030d"))
    );
    // users/user_tokens 不动（重跑也不动）
    assert!(s.get_user("u1").unwrap().is_some());
    assert_eq!(s.list_tokens("u1").unwrap().len(), 1);
}

/// purge 清 gen_cache L0 摘要缓存与
/// dream_state per-owner 水位键（两档均清——L0 摘要与水位都随 owner
/// 走，不分档）：u1 键族零残留（enc:o:<u> 精确 + `:t:` 会话子键 +
/// pf/lk/ent:o:<u>）；他人（u2 / 前缀边界 u11）与团队命名空间
/// （pf:o:team:eng 等）及非 per-owner 族（历史遗留的 feedback_cursor
/// 全局键）保留；幂等重跑零残留照旧。与 pg.rs harness 同族用例逐断言等价。
/// gen_cache DAO 已随 L0 退役删除（批 H）：种行/断言改直 SQL 夹具
/// （表停写不删、purge 级联仍对该表生效——断言原样保留）。
#[test]
fn purge_user_data_clears_gen_cache_and_dream_state_owner_keys() {
    let s = tmp_store();
    // gen_cache 直 SQL 夹具（种行 / 键在场断言）
    let seed_cache = |key: &str| {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "INSERT INTO gen_cache (cache_key, payload, fingerprint, updated_at)
             VALUES (?1, '{}', 'fp', '2026-12-15T00:00:00.000000000Z')
             ON CONFLICT(cache_key) DO UPDATE SET payload = excluded.payload",
            [key],
        )
        .unwrap();
    };
    let cache_present = |key: &str| {
        let c = s.inner.conn.lock().unwrap();
        c.query_row(
            "SELECT COUNT(*) FROM gen_cache WHERE cache_key = ?1",
            [key],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            > 0
    };
    // 预置：u1 键族（gen_cache 两参数行 + dream_state 四族五行）+
    // 他人 u2 / 前缀边界 u11 / 团队 / 全局游标
    let seed_u1 = || {
        seed_cache("l0:o=u1:s=0:l=0");
        seed_cache("l0:o=u1:s=8:l=15");
        s.set_dream_state("enc:o:u1", "42").unwrap();
        s.set_dream_state("enc:o:u1:t:mac-1:s-9", "hash-u1")
            .unwrap();
        s.set_dream_state("pf:o:u1", "2026-01-01T00:00:00Z")
            .unwrap();
        s.set_dream_state("lk:o:u1", "wm-u1").unwrap();
        s.set_dream_state("ent:o:u1", "wm-u1").unwrap();
    };
    seed_u1();
    seed_cache("l0:o=u11:s=0:l=0");
    seed_cache("l0:o=u2:s=0:l=0");
    s.set_dream_state("enc:o:u2", "7").unwrap();
    s.set_dream_state("pf:o:u2", "wm-u2").unwrap();
    s.set_dream_state("lk:o:u2", "wm-u2").unwrap();
    s.set_dream_state("ent:o:u2", "wm-u2").unwrap();
    s.set_dream_state("enc:o:u11", "9").unwrap();
    s.set_dream_state("pf:o:team:eng", "wm-team").unwrap();
    s.set_dream_state("lk:o:team:eng", "wm-team").unwrap();
    s.set_dream_state("ent:o:team:eng", "wm-team").unwrap();
    s.set_dream_state("feedback_cursor", "01ABC").unwrap();

    let assert_residue = |stage: &str| {
        assert!(
            !cache_present("l0:o=u1:s=0:l=0") && !cache_present("l0:o=u1:s=8:l=15"),
            "{stage}：u1 的 gen_cache L0 摘要键零残留"
        );
        for k in [
            "enc:o:u1",
            "enc:o:u1:t:mac-1:s-9",
            "pf:o:u1",
            "lk:o:u1",
            "ent:o:u1",
        ] {
            assert!(
                s.get_dream_state(k).unwrap().is_none(),
                "{stage}：u1 的 dream_state 键 {k} 零残留"
            );
        }
    };
    let assert_others = || {
        assert!(cache_present("l0:o=u2:s=0:l=0"));
        assert!(
            cache_present("l0:o=u11:s=0:l=0"),
            "前缀边界 l0:o=u11 不误删"
        );
        for (k, v) in [
            ("enc:o:u2", "7"),
            ("pf:o:u2", "wm-u2"),
            ("lk:o:u2", "wm-u2"),
            ("ent:o:u2", "wm-u2"),
            ("enc:o:u11", "9"),
            ("pf:o:team:eng", "wm-team"),
            ("lk:o:team:eng", "wm-team"),
            ("ent:o:team:eng", "wm-team"),
            ("feedback_cursor", "01ABC"),
        ] {
            assert_eq!(
                s.get_dream_state(k).unwrap().as_deref(),
                Some(v),
                "他人/团队/非 per-owner 键 {k} 保留"
            );
        }
    };

    // memories 档即清（不分档）
    s.purge_user_data("u1", PurgeScope::Memories, "human:admin")
        .unwrap();
    assert_residue("memories 档");
    assert_others();
    // full 档同清：重播种后再 purge 验证两档一致
    seed_u1();
    s.purge_user_data("u1", PurgeScope::Full, "human:admin")
        .unwrap();
    assert_residue("full 档");
    assert_others();
    // 幂等重跑：零残留照旧、保留面不动
    s.purge_user_data("u1", PurgeScope::Memories, "human:admin")
        .unwrap();
    assert_residue("幂等重跑");
    assert_others();
}

/// 取走 kv 行：值为 NULL 的行与 PG 同口径——取走（行被删）并返回 None，
/// 不报错。现有写入口不写 NULL，直接用 SQL 造一行。
#[test]
fn take_dream_state_treats_null_value_as_none() {
    let s = tmp_store();
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "INSERT INTO dream_state (key, value) VALUES ('take:null-value', NULL)",
            [],
        )
        .unwrap();
    }
    assert_eq!(
        s.take_dream_state("take:null-value").unwrap(),
        None,
        "NULL 值 → None（与 PG 的 Ok(None) 同口径）"
    );
    assert_eq!(
        s.get_dream_state("take:null-value").unwrap(),
        None,
        "行已删"
    );
}
