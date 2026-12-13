//! memories 查询族（随机/近期/来源指针/排序）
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
