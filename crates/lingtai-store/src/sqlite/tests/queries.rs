//! memories 查询族（随机/近期/陈化/置信度/排序）
use super::*;

#[test]
fn memories_by_source_matches_prefix_elements() {
    let s = tmp_store();
    let mut m1 = nm("带来源的会话记忆");
    m1.sources = vec![
        "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
        "other:source".into(),
    ];
    let m1 = s.add_memory(&m1).unwrap();
    let mut m2 = nm("无关来源记忆");
    m2.sources = vec!["lt:file:notes/x.md".into()];
    s.add_memory(&m2).unwrap();
    let m3 = s.add_memory(&nm("无来源记忆")).unwrap();

    // 完整 source 精确命中（幂等判重路径）
    assert_eq!(
        s.memories_by_source("lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa")
            .unwrap(),
        vec![m1.id.clone()]
    );
    // 前缀命中（数组内元素以 prefix 开头）
    assert_eq!(
        s.memories_by_source("lt:t:mac-1:2026-11-15").unwrap(),
        vec![m1.id.clone()]
    );
    // 前缀不命中：只匹配元素开头，不匹配元素中段/其它行
    assert!(
        s.memories_by_source("01jdz0aaaaaaaaaaaaaaaaaaaaaa")
            .unwrap()
            .is_empty()
    );
    assert!(
        s.memories_by_source("lt:t:mac-1:2026-11-16")
            .unwrap()
            .is_empty()
    );
    assert!(
        s.memories_by_source(&format!("lt:t:mac-1:2026-11-15:{}", m3.id))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn random_active_episodic_filters_type_status_and_limit() {
    // 纠错级抽查入口：只抽 active episodic，LIMIT 生效，0 → 空
    let s = tmp_store();
    let mut a1 = nm("active episodic 甲");
    a1.status = MemoryStatus::Active;
    let a1 = s.add_memory(&a1).unwrap();
    let mut a2 = nm("active episodic 乙");
    a2.status = MemoryStatus::Active;
    let a2 = s.add_memory(&a2).unwrap();
    let _pending = s
        .add_memory(&nm("pending episodic（默认状态，不可抽中）"))
        .unwrap();
    let mut conflict = nm("conflict episodic");
    conflict.status = MemoryStatus::Conflict;
    s.add_memory(&conflict).unwrap();
    let mut sem = nm("active semantic 语义记忆至少十个字符");
    sem.type_ = MemoryType::Semantic;
    sem.status = MemoryStatus::Active;
    s.add_memory(&sem).unwrap();

    assert!(s.random_active_episodic(0).unwrap().is_empty(), "n=0 → 空");
    let one = s.random_active_episodic(1).unwrap();
    assert_eq!(one.len(), 1, "LIMIT n 生效");
    let eligible = [a1.id.clone(), a2.id.clone()];
    assert!(eligible.contains(&one[0].id));
    let all = s.random_active_episodic(10).unwrap();
    assert_eq!(
        all.len(),
        2,
        "只抽 active episodic（pending/conflict/semantic 排除）"
    );
    assert!(
        all.iter()
            .all(|m| m.type_ == MemoryType::Episodic && m.status == MemoryStatus::Active)
    );
    assert!(all.iter().any(|m| m.id == a1.id) && all.iter().any(|m| m.id == a2.id));
}

#[test]
fn recent_active_episodic_orders_by_modified_desc_and_limits() {
    // 升级级扫描窗口：只收 active episodic，modified_at DESC（最近
    // 优先）+ id ASC 确定性排序，LIMIT 生效，0 → 空
    let s = tmp_store();
    let mut a1 = nm("升级窗口甲");
    a1.status = MemoryStatus::Active;
    let a1 = s.add_memory(&a1).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2)); // 确保 modified_at 严格递增
    let mut a2 = nm("升级窗口乙");
    a2.status = MemoryStatus::Active;
    let a2 = s.add_memory(&a2).unwrap();
    s.add_memory(&nm("pending episodic（默认状态，不进窗口）"))
        .unwrap();
    let mut conflict = nm("conflict episodic");
    conflict.status = MemoryStatus::Conflict;
    s.add_memory(&conflict).unwrap();
    let mut sem = nm("active semantic 语义记忆至少十个字符");
    sem.type_ = MemoryType::Semantic;
    sem.status = MemoryStatus::Active;
    s.add_memory(&sem).unwrap();

    assert!(
        s.recent_active_episodic(0).unwrap().is_empty(),
        "limit=0 → 空"
    );
    let one = s.recent_active_episodic(1).unwrap();
    assert_eq!(one.len(), 1, "LIMIT 生效");
    assert_eq!(one[0].id, a2.id, "最近修改者在前");
    let all = s.recent_active_episodic(10).unwrap();
    assert_eq!(
        all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec![a2.id.as_str(), a1.id.as_str()],
        "只收 active episodic（pending/conflict/semantic 排除），modified_at DESC"
    );
}

/// 衰减级窗口：三型 + active + 超龄（last_accessed 优先、NULL 回落
/// created_at）；user/feedback/pending/conflict/fresh 排除；id ASC
/// （游标分页键）；LIMIT 与 after 游标生效。
#[test]
fn stale_memories_filters_types_statuses_age_and_orders() {
    let s = tmp_store();
    let mut old_epis = nm("未访问超龄 episodic（created 回落判龄）");
    old_epis.status = MemoryStatus::Active;
    let old_epis = s.add_memory(&old_epis).unwrap();
    let mut older_sem = nm("访问超龄更久的 semantic 正文够长");
    older_sem.type_ = MemoryType::Semantic;
    older_sem.status = MemoryStatus::Active;
    let older_sem = s.add_memory(&older_sem).unwrap();
    let mut old_proc = nm("超龄 procedural 正文同样够长");
    old_proc.type_ = MemoryType::Procedural;
    old_proc.status = MemoryStatus::Active;
    let old_proc = s.add_memory(&old_proc).unwrap();
    let mut old_user = nm("超龄 user（铁则：永不衰减）");
    old_user.type_ = MemoryType::User;
    old_user.status = MemoryStatus::Active;
    let old_user = s.add_memory(&old_user).unwrap();
    let mut old_fb = nm("超龄 feedback（铁则：永不衰减）");
    old_fb.type_ = MemoryType::Feedback;
    old_fb.status = MemoryStatus::Active;
    let old_fb = s.add_memory(&old_fb).unwrap();
    let mut old_pending = nm("超龄 pending（非 active 不进窗口）");
    old_pending.status = MemoryStatus::Active;
    let old_pending = s.add_memory(&old_pending).unwrap();
    let mut old_conflict = nm("超龄 conflict（非 active 不进窗口）");
    old_conflict.status = MemoryStatus::Active;
    let old_conflict = s.add_memory(&old_conflict).unwrap();
    let fresh = s.add_memory(&nm("新记忆不进窗口")).unwrap();

    // 回拨（模块内直写连接）：episodic/proc/user/fb/pending/conflict
    // created_at 100 天前且 last_accessed NULL；semantic last_accessed
    // 120 天前（更陈旧，应排首）；fresh 不动；pending/conflict 再翻状态
    let ts = |d: i64| {
        (chrono::Utc::now() - chrono::TimeDelta::days(d))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    };
    {
        let conn = s.inner.conn.lock().unwrap();
        for id in [
            &old_epis.id,
            &old_proc.id,
            &old_user.id,
            &old_fb.id,
            &old_pending.id,
            &old_conflict.id,
        ] {
            conn.execute(
                "UPDATE memories SET created_at = ?1, last_accessed_at = NULL WHERE id = ?2",
                params![ts(100), id],
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE memories SET created_at = ?2, last_accessed_at = ?1 WHERE id = ?3",
            params![ts(120), ts(150), older_sem.id],
        )
        .unwrap();
    }
    s.set_status(&old_pending.id, MemoryStatus::Pending, "t", "seed")
        .unwrap();
    s.set_status(&old_conflict.id, MemoryStatus::Conflict, "t", "seed")
        .unwrap();

    assert!(
        s.stale_memories(90, None, 0).unwrap().is_empty(),
        "limit=0 → 空"
    );
    let one = s.stale_memories(90, None, 1).unwrap();
    assert_eq!(one.len(), 1, "LIMIT 生效");
    let all = s.stale_memories(90, None, 100).unwrap();
    // id ASC（ULID 字典序 = 时间序——游标分页键）
    let mut window_ids = vec![
        older_sem.id.as_str(),
        old_epis.id.as_str(),
        old_proc.id.as_str(),
    ];
    window_ids.sort_unstable();
    assert_eq!(
        all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        window_ids,
        "三型 + active + 超龄才进窗口；id ASC 排序（游标分页键）"
    );
    assert_eq!(
        one[0].id, window_ids[0],
        "limit=1 取 id 升序首位（按游标序而非陈旧度）"
    );
    // 游标分页：after 之后扫，窗口按 id 推进
    let page2 = s.stale_memories(90, Some(window_ids[0]), 100).unwrap();
    assert_eq!(
        page2.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        &window_ids[1..],
        "after 游标之后 → 剩余两条"
    );
    assert!(
        s.stale_memories(90, Some(window_ids[2]), 100)
            .unwrap()
            .is_empty(),
        "游标越过窗口末条 → 空（扫尽）"
    );
    assert!(
        s.stale_memories(400, None, 100).unwrap().is_empty(),
        "无超 400 天者 → 空（窗口按龄过滤）"
    );
    // 排除项显式对照（铁则两型 + 非 active 两条 + 新记忆）
    let all = s.stale_memories(90, None, 100).unwrap();
    let ids: Vec<&str> = all.iter().map(|m| m.id.as_str()).collect();
    for excluded in [
        &old_user.id,
        &old_fb.id,
        &old_pending.id,
        &old_conflict.id,
        &fresh.id,
    ] {
        assert!(
            !ids.contains(&excluded.as_str()),
            "{excluded} 不得进衰减窗口"
        );
    }
}

/// confidence 直写：不落版本链快照、不刷 modified_at；值域校验；
/// 未知 id → NotFound。
#[test]
fn adjust_confidence_direct_writes_without_snapshot() {
    let s = tmp_store();
    let mut m = nm("置信微调正文");
    m.status = MemoryStatus::Active;
    let m = s.add_memory(&m).unwrap();
    let modified_before = s
        .list_memories(None, None, None, None, None, 10, 0)
        .unwrap()
        .into_iter()
        .find(|x| x.id == m.id)
        .unwrap()
        .modified_at;

    let updated = s.adjust_confidence(&m.id, 0.42).unwrap();
    assert_eq!(updated.confidence, 0.42);
    assert_eq!(updated.modified_at, modified_before, "不得刷 modified_at");
    assert!(s.list_versions(&m.id).unwrap().is_empty(), "直写不进版本链");

    // 读回一致；再写一次幂等覆盖
    let got = s
        .list_memories(None, None, None, None, None, 10, 0)
        .unwrap()
        .into_iter()
        .find(|x| x.id == m.id)
        .unwrap();
    assert_eq!(got.confidence, 0.42);
    s.adjust_confidence(&m.id, 0.1).unwrap();
    assert_eq!(
        s.list_memories(None, None, None, None, None, 10, 0)
            .unwrap()
            .into_iter()
            .find(|x| x.id == m.id)
            .unwrap()
            .confidence,
        0.1
    );

    // 值域与存在性
    assert!(s.adjust_confidence(&m.id, 1.5).is_err(), "越界值拒绝");
    let err = s.adjust_confidence("01NOPE", 0.5).unwrap_err();
    assert!(err.to_string().contains("01NOPE"), "{err}");
}

#[test]
fn list_memories_orders_by_modified_desc() {
    let s = tmp_store();
    let a = s.add_memory(&nm("first")).unwrap();
    let b = s.add_memory(&nm("second")).unwrap();
    let list = s
        .list_memories(
            None,
            None,
            Some(&["personal:hjx".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .unwrap();
    assert_eq!(list[0].id, b.id); // 新的在前
    assert_eq!(list.len(), 2);
    assert!(list.iter().any(|m| m.id == a.id)); // a 也在列表中
}
