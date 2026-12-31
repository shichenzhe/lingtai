//! memories 域双后端等价用例（CRUD/提案状态机/版本回滚/as-of）。

use super::harness::*;
use crate::backend::{MemoryOrder, StoreBackend};
use chrono::{DateTime, Utc};
use lingtai_types::model::{
    CoreError, DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, Memory,
    MemoryStatus, MemoryType, NewMemory, ProposalPatch,
};

/// TTL（记忆级）PG 等价测：与 sqlite
/// `memory_ttl_semantics` 逐语义等价——TTL 过期行列表 exclude 面隐身 /
/// 全量面可见、永续零漂移、get 带字段直取、归一落库（PG 绑
/// TIMESTAMPTZ 经 parse 转换，RETURNING 归一串与 sqlite 同形）。
#[tokio::test]
async fn memory_ttl_semantics_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，TTL PG 用例跳过");
        return;
    };
    let s = &case.store;
    let mut expired = nm("过期临时偏好");
    expired.expires_at =
        Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
    let mut live = nm("未到期临时偏好");
    live.expires_at = Some(crate::backend::normalize_expires_at("2099-01-01T00:00:00Z").unwrap());
    let forever = nm("永续记忆");
    let e = s.add_memory(&expired).await.unwrap();
    let l = s.add_memory(&live).await.unwrap();
    let f = s.add_memory(&forever).await.unwrap();
    // 归一同形（RETURNING ts_str 归一——两后端字符串同形铁则）
    assert_eq!(
        l.expires_at.as_deref(),
        Some("2099-01-01T00:00:00.000000000Z"),
        "PG 归一串与 sqlite 同形"
    );
    // get 单条带字段直取
    let got = s.get_memory(&e.id).await.unwrap().unwrap();
    assert_eq!(
        got.expires_at.as_deref(),
        Some("2020-01-01T00:00:00.000000000Z")
    );
    // 列表 exclude 面隐身 / 全量面可见
    let vis = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            true,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .await
        .unwrap();
    let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
    assert!(!ids.contains(&e.id.as_str()), "过期行 exclude 面隐身");
    assert!(ids.contains(&l.id.as_str()) && ids.contains(&f.id.as_str()));
    let all = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .await
        .unwrap();
    assert_eq!(all.len(), 3, "全量面不过滤");
}

#[tokio::test]
async fn roundtrip_memory() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("会话中敲定 X 方案")).await.unwrap();
        assert_eq!(m.id.len(), 26, "[{name}] ULID");
        let got = b.get_memory(&m.id).await.unwrap().unwrap();
        assert_eq!(got.body, "会话中敲定 X 方案", "[{name}]");
        assert!(
            got.last_accessed_at.is_some(),
            "[{name}] get 应刷新 last_accessed_at"
        );
    }
}

/// 静默读不写访问时刻——两个检索面的命中行回填都压在这个原语上：新建行经 `get_memory_quiet`
/// 读回同一行、`last_accessed_at` 仍为空（返回值与经 `list_memories` 读回的落库值都看），
/// 同一行随后响读才写上（对照）。SQLite 侧的白盒专项见 `sqlite/tests/schema_status.rs`。
#[tokio::test]
async fn get_memory_quiet_does_not_stamp_last_accessed_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("静默读用例")).await.unwrap();
        let quiet = b.get_memory_quiet(&m.id).await.unwrap();
        assert_eq!(
            quiet.as_ref().map(|x| x.body.as_str()),
            Some("静默读用例"),
            "[{name}] 静默读取到同一行"
        );
        assert_eq!(
            quiet.as_ref().and_then(|x| x.last_accessed_at.as_deref()),
            None,
            "[{name}] 静默读的返回值不带访问时刻"
        );
        let stored = b
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap();
        let stored = stored.iter().find(|x| x.id == m.id).unwrap();
        assert_eq!(
            stored.last_accessed_at, None,
            "[{name}] 静默读不写 last_accessed_at"
        );
        let loud = b.get_memory(&m.id).await.unwrap().unwrap();
        assert!(
            loud.last_accessed_at.is_some(),
            "[{name}] 对照：同一行响读才写访问时刻"
        );
    }
}

/// 批量回写命中时间双后端等价——只动传入 id、空切片空转、
/// 未知 id 静默；时间戳 RFC3339 可解析且贴 now（1 天窗内）。
/// 经 list_memories 读回（不经 get，避免其自带单条刷新污染观察）。
#[tokio::test]
async fn touch_accessed_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m1 = b.add_memory(&nm("回写甲")).await.unwrap();
        let m2 = b.add_memory(&nm("回写乙")).await.unwrap();
        let m3 = b.add_memory(&nm("不回写丙")).await.unwrap();

        // 空切片 → Ok 空转
        b.touch_accessed(&[]).await.unwrap();
        let mems = b
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap();
        assert!(
            mems.iter().all(|m| m.last_accessed_at.is_none()),
            "[{name}] 空切片不得回写任何行"
        );

        // 命中两条（含一条未知 id）：仅 m1/m2 落 last_accessed_at
        b.touch_accessed(&[m1.id.clone(), "01NOPE".into(), m2.id.clone()])
            .await
            .unwrap();
        let mems = b
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap();
        let accessed_of = |id: &str| {
            mems.iter()
                .find(|m| m.id == id)
                .unwrap()
                .last_accessed_at
                .clone()
        };
        assert!(accessed_of(&m3.id).is_none(), "[{name}] 未传入 id 不得回写");
        for id in [&m1.id, &m2.id] {
            let t = accessed_of(id)
                .unwrap_or_else(|| panic!("[{name}] 传入 id {id} 应回写 last_accessed_at"));
            let t = chrono::DateTime::parse_from_rfc3339(&t)
                .unwrap_or_else(|e| panic!("[{name}] 非 RFC3339：{t}（{e}）"));
            let delta = (Utc::now() - t.with_timezone(&Utc)).num_seconds().abs();
            assert!(delta < 86_400, "[{name}] 回写时间应贴 now（得 {delta}s）");
        }
    }
}

#[tokio::test]
async fn update_writes_version_snapshot() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("v1")).await.unwrap();
        let mut upd = nm("v2");
        upd.body = "v2".into();
        let m2 = b
            .update_memory(&m.id, &upd, "human:hjx", "修正措辞")
            .await
            .unwrap();
        assert_eq!(m2.body, "v2", "[{name}]");
        let vs = b.list_versions(&m.id).await.unwrap();
        assert_eq!(vs.len(), 1, "[{name}] update 应落一条版本快照");
        // snapshot 列 = 旧态全文 JSON（M111/R7-G 版本 diff 面数据源）：
        // 快照可解析、body 为改前旧值
        let snap: serde_json::Value = serde_json::from_str(&vs[0].4)
            .unwrap_or_else(|e| panic!("[{name}] snapshot 应为 JSON 全文: {e}"));
        assert_eq!(snap["body"], "v1", "[{name}] snapshot.body = 改前旧值");
    }
}

/// 前缀命中返回完整行（含 status，按 id 升序）；数组任一元素命中即
/// 入选；前缀比较逐字节精确（大小写宽容的误命中面在两后端同为空）。
#[tokio::test]
async fn memories_by_source_prefix_rows_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut m1 = nm("新格式命中");
        m1.sources = vec![
            "other:src".into(),
            format!("lt:t:mac1:s-1:{}", "ab".repeat(8)),
        ];
        let m1 = b.add_memory(&m1).await.unwrap();
        let mut m2 = nm("pending 之外的状态也要能读回");
        m2.status = MemoryStatus::Active;
        m2.sources = vec![format!("lt:t:mac1:s-1:{}", "cd".repeat(8))];
        let m2 = b.add_memory(&m2).await.unwrap();
        let mut m3 = nm("大小写近失");
        m3.sources = vec!["lt:t:mac1:S-1:deadbeefdeadbeef".into()];
        b.add_memory(&m3).await.unwrap();

        let rows = b.memories_by_source_prefix("lt:t:mac1:s-1:").await.unwrap();
        // m1/m2 同毫秒创建时 ULID 随机部可逆序——期望先排序，
        // 断言的契约是"按 id 升序返回"而非"按插入序"（基线复跑 7/8 假失败）
        let mut want = vec![m1.id.clone(), m2.id.clone()];
        want.sort();
        assert_eq!(
            rows.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            want,
            "[{name}] 前缀命中按 id 升序，数组任一元素命中即入选"
        );
        let m2_row = rows.iter().find(|m| m.id == m2.id).expect("m2 必在命中集");
        assert_eq!(
            m2_row.status,
            MemoryStatus::Active,
            "[{name}] 整行含 status"
        );
        assert_eq!(m2_row.body, "pending 之外的状态也要能读回", "[{name}]");

        // 逐字节精确：大小写差异不命中（substr 等值 / starts_with 同口径）
        let mixed = b.memories_by_source_prefix("lt:t:mac1:S-1:").await.unwrap();
        assert_eq!(mixed.len(), 1, "[{name}] 大小写近失恰好命中自身键");
        assert_eq!(mixed[0].body, "大小写近失");

        // 与既有 id 口径同命中集
        assert_eq!(
            b.memories_by_source_prefix("lt:t:mac1:")
                .await
                .unwrap()
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>(),
            b.memories_by_source("lt:t:mac1:").await.unwrap(),
            "[{name}] 与 memories_by_source 前缀语义一致"
        );
    }
}

// ---- 软失效联动门面（双后端等价） ----

#[tokio::test]
async fn memories_by_source_matches_prefix_elements() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut m1 = nm("带来源的会话记忆");
        m1.sources = vec![
            "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            "other:source".into(),
        ];
        let m1 = b.add_memory(&m1).await.unwrap();
        let mut m2 = nm("无关来源记忆");
        m2.sources = vec!["lt:file:notes/x.md".into()];
        b.add_memory(&m2).await.unwrap();
        let m3 = b.add_memory(&nm("无来源记忆")).await.unwrap();

        assert_eq!(
            b.memories_by_source("lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa")
                .await
                .unwrap(),
            vec![m1.id.clone()],
            "[{name}] 完整 source 精确命中"
        );
        assert_eq!(
            b.memories_by_source("lt:t:mac-1:2026-11-15").await.unwrap(),
            vec![m1.id.clone()],
            "[{name}] 前缀命中"
        );
        assert!(
            b.memories_by_source("01jdz0aaaaaaaaaaaaaaaaaaaaaa")
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 不匹配元素中段"
        );
        assert!(
            b.memories_by_source("lt:t:mac-1:2026-11-16")
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 不匹配其它日期"
        );
        assert!(
            b.memories_by_source(&format!("lt:t:mac-1:2026-11-15:{}", m3.id))
                .await
                .unwrap()
                .is_empty(),
            "[{name}] 拼接 id 不构成命中"
        );
    }
}

/// 升级级扫描窗口双后端等价——只收 active episodic、
/// modified_at DESC（最近优先）、LIMIT 生效、0 → 空。
#[tokio::test]
async fn recent_active_episodic_orders_and_limits() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut a1 = nm("升级窗口甲");
        a1.status = MemoryStatus::Active;
        let a1 = b.add_memory(&a1).await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2)); // modified_at 严格递增
        let mut a2 = nm("升级窗口乙");
        a2.status = MemoryStatus::Active;
        let a2 = b.add_memory(&a2).await.unwrap();
        b.add_memory(&nm("pending episodic（默认状态，不进窗口）"))
            .await
            .unwrap();
        let mut conflict = nm("conflict episodic");
        conflict.status = MemoryStatus::Conflict;
        b.add_memory(&conflict).await.unwrap();
        let mut sem = nm("active semantic 语义记忆至少十个字符");
        sem.type_ = MemoryType::Semantic;
        sem.status = MemoryStatus::Active;
        b.add_memory(&sem).await.unwrap();

        assert!(
            b.recent_active_episodic(0).await.unwrap().is_empty(),
            "[{name}] limit=0 → 空"
        );
        let one = b.recent_active_episodic(1).await.unwrap();
        assert_eq!(one.len(), 1, "[{name}] LIMIT 生效");
        assert_eq!(one[0].id, a2.id, "[{name}] 最近修改者在前");
        let all = b.recent_active_episodic(10).await.unwrap();
        assert_eq!(
            all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec![a2.id.as_str(), a1.id.as_str()],
            "[{name}] 只收 active episodic，modified_at DESC"
        );
    }
}

#[tokio::test]
async fn list_memories_orders_by_modified_desc() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let a = b.add_memory(&nm("first")).await.unwrap();
        let b2 = b.add_memory(&nm("second")).await.unwrap();
        let list = b
            .list_memories(
                None,
                None,
                Some(&["personal:hjx".to_string()][..]),
                None,
                None,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(list[0].id, b2.id, "[{name}] 新的在前");
        assert_eq!(list.len(), 2, "[{name}]");
        assert!(list.iter().any(|m| m.id == a.id), "[{name}]");
    }
}

#[tokio::test]
async fn list_memories_filters_and_limits() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.add_memory(&NewMemory {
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
        .await
        .unwrap();
        b.add_memory(&nm("episodic one")).await.unwrap();
        b.add_memory(&nm("episodic two")).await.unwrap();

        let sem = b
            .list_memories(
                Some(std::slice::from_ref(&MemoryType::Semantic)),
                Some(&MemoryStatus::Active),
                Some(&["team:eng".to_string()][..]),
                None,
                None,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(sem.len(), 1, "[{name}]");
        assert_eq!(sem[0].type_, MemoryType::Semantic, "[{name}]");

        let pending = b
            .list_memories(None, Some(&MemoryStatus::Pending), None, None, None, 10, 0)
            .await
            .unwrap();
        assert_eq!(pending.len(), 2, "[{name}]");
        assert!(
            pending.iter().all(|m| m.scope == "personal:hjx"),
            "[{name}]"
        );

        let limited = b
            .list_memories(None, None, None, None, None, 1, 0)
            .await
            .unwrap();
        assert_eq!(limited.len(), 1, "[{name}] SQL LIMIT 生效");
    }
}

// ---- 事件 ----

#[tokio::test]
async fn set_status_snapshots_and_updates() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("v1")).await.unwrap();
        let m2 = b
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "确认无误", None)
            .await
            .unwrap();
        assert_eq!(m2.status, MemoryStatus::Active, "[{name}]");
        assert_eq!(m2.body, "v1", "[{name}] 只改状态，内容不动");
        assert_eq!(m2.created_at, m.created_at, "[{name}] created_at 不变");
        assert!(m2.modified_at >= m.modified_at, "[{name}] modified_at 刷新");
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            1,
            "[{name}] set_status 应落一条版本快照"
        );
    }
}

/// scope 前置条件（#62/#85）：调用方判权时读到的 scope 与行锁下的现 scope
/// 比对——相符照常翻转；行已迁 scope 即 `Stale` 且零写（版本链不动、状态
/// 不变）；`None` 不比对（内部系统调用零漂移）。
#[tokio::test]
async fn set_status_expected_scope_precondition() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("v1")).await.unwrap();

        // 相符：照常翻转
        let m2 = b
            .set_status(
                &m.id,
                MemoryStatus::Active,
                "human:hjx",
                "确认",
                Some(&m.scope),
            )
            .await
            .unwrap();
        assert_eq!(m2.status, MemoryStatus::Active, "[{name}]");
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            1,
            "[{name}] 相符翻转落一条快照"
        );

        // 行被迁 scope（update_memory 快照 +1）后带旧 scope 写 → Stale 零写
        let mut moved = nm("v1-moved");
        moved.scope = "team:r3-target".into();
        moved.status = MemoryStatus::Active;
        b.update_memory(&m.id, &moved, "human:hjx", "迁 scope")
            .await
            .unwrap();
        let versions = b.list_versions(&m.id).await.unwrap().len();
        let err = b
            .set_status(
                &m.id,
                MemoryStatus::Archived,
                "human:hjx",
                "归档",
                Some(&m.scope),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))),
            "[{name}] 迁 scope 后带旧 scope 写应 Stale：{err:#}"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            versions,
            "[{name}] 判负写不落快照"
        );
        let cur = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(cur.status, MemoryStatus::Active, "[{name}] 状态未被改");
        assert_eq!(cur.scope, "team:r3-target", "[{name}] scope 未被改");

        // 现值相符的写仍放行
        let m3 = b
            .set_status(
                &m.id,
                MemoryStatus::Archived,
                "human:hjx",
                "归档",
                Some("team:r3-target"),
            )
            .await
            .unwrap();
        assert_eq!(m3.status, MemoryStatus::Archived, "[{name}]");
    }
}

/// TOCTOU 收口：archived 守卫在写点原子判定，被拒写连同
/// 版本快照一并回滚；缺 id 的错误种类保持 NotFound。
#[tokio::test]
async fn update_and_set_status_guard_archived_atomically() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("v1")).await.unwrap();
        b.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档", None)
            .await
            .unwrap();

        // 稳态保持：整体更新携带的 status 与行一致（archived→archived）放行
        let mut same = nm("v2-archived");
        same.status = MemoryStatus::Archived;
        let m2 = b
            .update_memory(&m.id, &same, "human:hjx", "归档后改正文")
            .await
            .unwrap();
        assert_eq!(m2.status, MemoryStatus::Archived, "[{name}]");
        assert_eq!(m2.body, "v2-archived", "[{name}]");

        // 竞态本体：归档前 get 的过期合并值整体写回 → 原子拒绝，快照回滚
        let stale = nm("v3-stale-pending");
        let versions_before = b.list_versions(&m.id).await.unwrap().len();
        let err = b
            .update_memory(&m.id, &stale, "human:hjx", "edit via PATCH")
            .await
            .unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_))
            ),
            "[{name}] 过期合并写应被 IllegalTransition 拒绝（得 {err}）"
        );
        let got = b.get_memory(&m.id).await.unwrap().unwrap();
        assert_eq!(
            got.status,
            MemoryStatus::Archived,
            "[{name}] 被拒写不得复活归档行"
        );
        assert_eq!(got.body, "v2-archived", "[{name}] 被拒写不得改动正文");
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            versions_before,
            "[{name}] 被拒写的版本快照随事务回滚"
        );

        // set_status 同守卫：archived→active 拒；archived→archived 幂等放行
        let err = b
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复活未遂", None)
            .await
            .unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_))
            ),
            "[{name}]"
        );
        assert_eq!(
            b.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Archived,
            "[{name}]"
        );
        b.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "幂等归档", None)
            .await
            .unwrap();

        // 缺 id 的错误种类保持 NotFound（api 层 404 语义的根）
        assert!(
            matches!(
                b.update_memory("nope", &nm("x"), "human:hjx", "r")
                    .await
                    .unwrap_err()
                    .downcast_ref::<CoreError>(),
                Some(CoreError::NotFound(_))
            ),
            "[{name}]"
        );
        assert!(
            matches!(
                b.set_status("nope", MemoryStatus::Active, "human:hjx", "r", None)
                    .await
                    .unwrap_err()
                    .downcast_ref::<CoreError>(),
                Some(CoreError::NotFound(_))
            ),
            "[{name}]"
        );
    }
}

// ---- 提案族（与 sqlite 六用例逐断言等价）----

/// active semantic 记忆夹具（提案目标行）。
async fn active_memory(b: &dyn StoreBackend, scope: &str) -> Memory {
    b.add_memory(&NewMemory {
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
    .await
    .unwrap()
}

/// propose edit 成功形态：提案行 pending / 继承 type+scope+title /
/// body 换新 / sources 恰一根 lt:edit: 指针；目标行零改动。
#[tokio::test]
async fn propose_edit_creates_pending_linked_row() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = b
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
            .await
            .unwrap();
        let p = b
            .propose_memory_edit(&t.id, &patch_of("提案正文也至少十个字符"))
            .await
            .unwrap();
        assert_eq!(p.status, MemoryStatus::Pending, "[{name}]");
        assert_eq!(p.type_, MemoryType::Semantic, "[{name}]");
        assert_eq!(p.scope, "personal:u1", "[{name}]");
        assert_eq!(p.title.as_deref(), Some("原题"), "[{name}]");
        assert_eq!(p.body, "提案正文也至少十个字符", "[{name}]");
        assert_eq!(
            p.sources,
            vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
            "[{name}]"
        );
        let after = b.get_memory_quiet(&t.id).await.unwrap().unwrap();
        assert_eq!(
            after.body, "原始正文至少十个字符以上",
            "[{name}] 目标行评审期零改动"
        );
    }
}

/// 校验矩阵：缺目标 NotFound；目标非 active IllegalTransition；
/// 目标是提案行 Invalid；全空 patch Invalid；单开提案互斥 Invalid
///（edit 与 deprecate 互斥同证）；semantic body <10 字符 Invalid。
#[tokio::test]
async fn propose_edit_validation_matrix() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_memory(b.as_ref(), "personal:u1").await;
        assert!(
            matches!(
                b.propose_memory_edit("01NOPE", &patch_of("x 至少十个字符哦"))
                    .await,
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
            ),
            "[{name}] 缺目标 NotFound"
        );
        let pend = b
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
            .await
            .unwrap();
        assert!(
            matches!(
                b.propose_memory_edit(&pend.id, &patch_of("x 至少十个字符哦"))
                    .await,
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "[{name}] 目标非 active 拒"
        );
        assert!(
            b.propose_memory_edit(&t.id, &ProposalPatch::default())
                .await
                .is_err(),
            "[{name}] 全空 patch 拒"
        );
        assert!(
            b.propose_memory_edit(&t.id, &patch_of("短")).await.is_err(),
            "[{name}] semantic <10 chars 拒"
        );
        let p1 = b
            .propose_memory_edit(&t.id, &patch_of("第一版提案正文十個字以上哦"))
            .await
            .unwrap();
        assert!(
            b.propose_memory_edit(&t.id, &patch_of("第二版提案正文十個字以上哦"))
                .await
                .is_err(),
            "[{name}] 单开提案互斥"
        );
        assert!(
            b.propose_memory_deprecation(&t.id, "也想废弃")
                .await
                .is_err(),
            "[{name}] deprecate 与 edit 同锁互斥"
        );
        // 驳回后可再提案
        b.set_status(&p1.id, MemoryStatus::Archived, "human:t", "驳回", None)
            .await
            .unwrap();
        assert!(
            b.propose_memory_edit(&t.id, &patch_of("驳回后新提案十个字以上"))
                .await
                .is_ok()
        );
    }
}

/// 目标 archived：propose 与 apply 双拒（IllegalTransition）。
#[tokio::test]
async fn archived_target_rejected_on_propose_and_apply() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_memory(b.as_ref(), "personal:u1").await;
        b.set_status(&t.id, MemoryStatus::Archived, "human:t", "归档", None)
            .await
            .unwrap();
        assert!(
            matches!(
                b.propose_memory_edit(&t.id, &patch_of("对归档行提案十个字以上"))
                    .await,
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "[{name}] archived 目标 propose 拒"
        );
        // 先提案后归档 → apply 拒且提案行不动
        let t2 = active_memory(b.as_ref(), "personal:u1").await;
        let p = b
            .propose_memory_edit(&t2.id, &patch_of("先提案后归档十个字以上"))
            .await
            .unwrap();
        b.set_status(&t2.id, MemoryStatus::Archived, "human:t", "归档", None)
            .await
            .unwrap();
        assert!(
            matches!(
                b.apply_memory_proposal(&p.id, "human:t", "批准", None, None).await,
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "[{name}] archived 目标 apply 拒"
        );
        assert_eq!(
            b.get_memory_quiet(&p.id).await.unwrap().unwrap().status,
            MemoryStatus::Pending,
            "[{name}] 提案行不动"
        );
    }
}

/// 提案行不可嵌套提案（目标 sources 含 lt:edit:/lt:deprecate: → Invalid）。
#[tokio::test]
async fn cannot_propose_on_proposal_row() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_memory(b.as_ref(), "personal:u1").await;
        let p = b
            .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
            .await
            .unwrap();
        assert!(
            b.propose_memory_edit(&p.id, &patch_of("对提案行提案十个字以上"))
                .await
                .is_err(),
            "[{name}]"
        );
        assert!(
            b.propose_memory_deprecation(&p.id, "对提案行废弃")
                .await
                .is_err(),
            "[{name}]"
        );
    }
}

/// 并发补强（PG 双连接并发）：两并发 propose 打同一 active
/// 目标——目标行首读 FOR UPDATE 在行上串行化两写方，恰一胜一败，
/// 且结果与交错顺序无关（败者阻塞至胜者提交后，EXISTS 单开检查必
/// 判中 → Invalid "an open proposal already exists"）。tokio::join!
/// 两事务并发持两条池内连接（connect 缺省 max=4，守卫占 1 余 3）
/// 真实打到双连接；无 sleep、断言确定性结果。sqlite 侧由单连接互斥
/// 天然串行，顺序双提案互斥已由 `propose_edit_validation_matrix`
/// 覆盖，不重复建例。
#[tokio::test]
async fn propose_concurrent_dual_connection_single_winner() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，并发双提案用例跳过");
        return;
    };
    let store = &case.store;
    let t = active_memory(store, "personal:u1").await;
    // patch 先落局部：join! 臂内的 &临时 会 E0716（future 借用跨 await）
    let pa = patch_of("并发提案甲正文十个字以上");
    let pb = patch_of("并发提案乙正文十个字以上");
    let (ra, rb) = tokio::join!(
        store.propose_memory_edit(&t.id, &pa),
        store.propose_memory_edit(&t.id, &pb),
    );
    let (winner, loser) = match (ra, rb) {
        (Ok(w), Err(l)) => (w, l),
        (Err(l), Ok(w)) => (w, l),
        _ => panic!("并发双提案应恰一胜一败"),
    };
    // 胜者：pending 提案行，sources 恰一根 lt:edit: 指针
    assert_eq!(
        winner.status,
        MemoryStatus::Pending,
        "胜者为 pending 提案行"
    );
    assert_eq!(
        winner.sources,
        vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
        "胜者提案行指针指向目标"
    );
    // 败者：Invalid 且消息含单开互斥文案
    assert!(
        matches!(
            loser.downcast_ref::<CoreError>(),
            Some(CoreError::Invalid(_))
        ),
        "败者应 Invalid，实际：{loser:?}"
    );
    assert!(
        loser
            .to_string()
            .contains("an open proposal already exists"),
        "败者消息应含单开互斥文案，实际：{loser}"
    );
}

/// apply edit：目标行版本链 +1（reason=传参）、内容四字段落、sources
/// 保目标自带（不带提案指针）、提案行归档且归档快照 reason="proposal applied"。
#[tokio::test]
async fn apply_edit_updates_target_and_archives_proposal() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = b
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
            .await
            .unwrap();
        let p = b
            .propose_memory_edit(
                &t.id,
                &ProposalPatch {
                    title: Some("新题".into()),
                    body: Some("提案正文也是十个字以上".into()),
                    tags: Some(vec!["new".into()]),
                    confidence: Some(0.9),
                },
            )
            .await
            .unwrap();
        let updated = b
            .apply_memory_proposal(
                &p.id,
                "human:rev",
                lingtai_types::reasons::EDIT_PROPOSAL_APPLY,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(updated.id, t.id, "[{name}]");
        assert_eq!(updated.status, MemoryStatus::Active, "[{name}]");
        assert_eq!(updated.body, "提案正文也是十个字以上", "[{name}]");
        assert_eq!(updated.title.as_deref(), Some("新题"), "[{name}]");
        assert_eq!(updated.tags, vec!["new".to_string()], "[{name}]");
        assert_eq!(updated.confidence, 0.9, "[{name}]");
        assert_eq!(
            updated.sources,
            vec!["lt:file:x.md".to_string()],
            "[{name}] sources 保目标自带"
        );
        let vs = b.list_versions(&t.id).await.unwrap();
        assert_eq!(vs.len(), 1, "[{name}]");
        assert_eq!(vs[0].1, "human:rev", "[{name}]");
        let pv = b.list_versions(&p.id).await.unwrap();
        assert_eq!(pv.len(), 1, "[{name}]");
        assert_eq!(
            pv[0].2.as_deref(),
            Some("proposal applied"),
            "[{name}] 提案行归档快照"
        );
        assert_eq!(
            b.get_memory_quiet(&p.id).await.unwrap().unwrap().status,
            MemoryStatus::Archived,
            "[{name}]"
        );
    }
}

/// apply deprecate：目标置 conflict（软失效）+ 提案行归档；目标内容不变。
#[tokio::test]
async fn apply_deprecate_sets_conflict() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_memory(b.as_ref(), "personal:u1").await;
        let p = b
            .propose_memory_deprecation(&t.id, "这条过时了：新版本已上线替代")
            .await
            .unwrap();
        assert_eq!(
            p.type_,
            MemoryType::Feedback,
            "[{name}] deprecate 提案 type=feedback"
        );
        assert!(p.body.contains("过时了"), "[{name}]");
        assert_eq!(
            p.sources,
            vec![format!("lt:deprecate:{}", t.id)],
            "[{name}]"
        );
        let updated = b
            .apply_memory_proposal(
                &p.id,
                "human:rev",
                lingtai_types::reasons::DEPRECATE_PROPOSAL_APPLY,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(updated.status, MemoryStatus::Conflict, "[{name}]");
        assert_eq!(
            updated.body, "原始正文至少十个字符以上",
            "[{name}] 内容不变"
        );
        assert_eq!(
            b.get_memory_quiet(&p.id).await.unwrap().unwrap().status,
            MemoryStatus::Archived,
            "[{name}]"
        );
    }
}

/// apply 防御：提案行非 pending / 无指针行 / 目标缺失 → 拒。
#[tokio::test]
async fn apply_rejects_non_pending_pointerless_and_missing() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_memory(b.as_ref(), "personal:u1").await;
        assert!(
            matches!(
                b.apply_memory_proposal(&t.id, "h", "r", None, None).await,
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "[{name}] 无指针普通行拒"
        );
        assert!(
            matches!(
                b.apply_memory_proposal("01NOPE", "h", "r", None, None).await,
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
            ),
            "[{name}] 提案缺失 NotFound"
        );
        let p = b
            .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
            .await
            .unwrap();
        b.apply_memory_proposal(&p.id, "h", "r", None, None)
            .await
            .unwrap();
        assert!(
            matches!(
                b.apply_memory_proposal(&p.id, "h", "r", None, None).await,
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "[{name}] 已归档提案重放拒"
        );
    }
}

/// 伪造提案行夹具：写面的 `sources` 可自带指针——落在本 scope、指向
/// 别处的目标。
async fn forged_pointer_row(b: &dyn StoreBackend, scope: &str, source: String) -> Memory {
    b.add_memory(&NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: None,
        body: "伪造的编辑正文十个汉字以上".into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources: vec![source],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// 同 scope 守卫：提案行与目标不同 scope（写面 `sources` 自带指针的伪造
/// 行）→ 拒，目标与提案行都不动、无版本残留；同 scope 指针行照常应用。
#[tokio::test]
async fn apply_rejects_cross_scope_proposal() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let victim = active_memory(b.as_ref(), "personal:victim").await;
        let versions = b.list_versions(&victim.id).await.unwrap().len();
        // edit 与 deprecate 两种指针；带不带置顶前置条件都在守卫处拒
        for (prefix, expected) in [
            (EDIT_PROPOSAL_POINTER_PREFIX, None),
            (DEPRECATE_PROPOSAL_POINTER_PREFIX, Some(false)),
        ] {
            let forged = forged_pointer_row(
                b.as_ref(),
                "personal:attacker",
                format!("{prefix}{}", victim.id),
            )
            .await;
            let err = b
                .apply_memory_proposal(&forged.id, "attacker", "approve", expected, None)
                .await
                .unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(s)) if s.contains("outside its scope")),
                "[{name}] 跨 scope 提案拒：{err:#}"
            );
            let fresh = b.get_memory(&victim.id).await.unwrap().unwrap();
            assert_eq!(fresh.status, MemoryStatus::Active, "[{name}] 目标状态不动");
            assert_eq!(fresh.body, victim.body, "[{name}] 目标正文不动");
            assert_eq!(
                b.list_versions(&victim.id).await.unwrap().len(),
                versions,
                "[{name}] 目标无版本残留"
            );
            let row = b.get_memory(&forged.id).await.unwrap().unwrap();
            assert_eq!(
                row.status,
                MemoryStatus::Pending,
                "[{name}] 伪造行留 pending"
            );
        }
        // 正向对照：同 scope 的指针行照常应用（批准者对本 scope 有裁决权）
        let same = forged_pointer_row(
            b.as_ref(),
            "personal:victim",
            format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", victim.id),
        )
        .await;
        b.apply_memory_proposal(&same.id, "victim", "approve", None, None)
            .await
            .unwrap();
        let fresh = b.get_memory(&victim.id).await.unwrap().unwrap();
        assert_eq!(
            fresh.body, "伪造的编辑正文十个汉字以上",
            "[{name}] 同 scope 应用"
        );
    }
}

#[tokio::test]
async fn versions_and_rollback_restores() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("第一版正文：使用 pnpm")).await.unwrap();
        let v2 = nm("第二版正文：改用 bun");
        b.update_memory(&m.id, &v2, "human:hjx", "改写")
            .await
            .unwrap();
        b.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾", None)
            .await
            .unwrap();

        // 版本链升序 + actor/reason 原样；未知 id → 空
        let vs = b.list_versions(&m.id).await.unwrap();
        let nos: Vec<i64> = vs.iter().map(|(n, ..)| *n).collect();
        assert_eq!(nos, vec![1, 2], "[{name}]");
        assert_eq!(vs[0].1, "human:hjx", "[{name}]");
        assert_eq!(vs[0].2.as_deref(), Some("改写"), "[{name}]");
        assert_eq!(vs[1].1, "dream", "[{name}]");
        assert!(vs.iter().all(|(_, _, _, at, _)| !at.is_empty()), "[{name}]");
        assert!(
            b.list_versions("nope").await.unwrap().is_empty(),
            "[{name}]"
        );

        // rollback 到 v1：内容与状态整体还原、版本链 +1
        let restored = b
            .rollback_memory(&m.id, 1, "human:hjx", None)
            .await
            .unwrap();
        assert_eq!(restored.memory.body, "第一版正文：使用 pnpm", "[{name}]");
        assert_eq!(
            restored.memory.status,
            MemoryStatus::Pending,
            "[{name}] 快照含原状态"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            3,
            "[{name}] rollback 前的当前行再快照一条"
        );

        // 回滚到不存在的版本 → NotFound（含版本号）
        let err = b
            .rollback_memory(&m.id, 99, "human:hjx", None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("99"), "[{name}] {err:#}");
    }
}

/// as-of 历史读双后端等价：夹具同 sqlite 内联款
/// （add → update 改 body → set_status 归档 → 稳态 update），黑盒以
/// `list_versions` 带回的 at 原串为界（±1ns 派生归一串）——区间语义
/// （快照 N = 第 N 次变更前状态：`at(vK) <= T < at(vK+1)` → v_{K+1}
/// 快照）/ 边界（T == at(vK) → 严格大于 → v_{K+1}）/ version_no 配对 /
/// quiet / 未知与空入参 / rollback 追加快照不打扰旧区间，两后端同判。
/// 夹具各变更间小睡 2ms：保证链 at 严格递增（区间界前提，前置断言）。
#[tokio::test]
async fn get_memory_as_of_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let nap = || async { tokio::time::sleep(std::time::Duration::from_millis(2)).await };
        let m = b.add_memory(&nm("body-v1")).await.unwrap();
        nap().await;
        let m2 = b
            .update_memory(&m.id, &nm("body-v2"), "human:hjx", "第一次改写")
            .await
            .unwrap();
        nap().await;
        let m3 = b
            .set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档", None)
            .await
            .unwrap();
        let mut u4 = nm("body-v4");
        u4.status = MemoryStatus::Archived; // 稳态保持：archived→archived 放行
        nap().await;
        let m4 = b
            .update_memory(&m.id, &u4, "human:hjx", "归档后修正")
            .await
            .unwrap();

        let vs = b.list_versions(&m.id).await.unwrap();
        assert_eq!(vs.len(), 3, "[{name}] 三次变更应落三条快照");
        let at = |i: usize| vs[i].3.clone();
        // 前提：链 at 严格递增（夹具小睡保证；塌平则区间界失义）
        assert!(
            at(0) < at(1) && at(1) < at(2),
            "[{name}] 夹具 at 须严格递增：{:?}",
            [at(0), at(1), at(2)]
        );
        // 归一串 ±1ns 派生（与 at 原串同定宽形态）
        let ns = |s: &str, d: i64| {
            (DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
                + chrono::TimeDelta::nanoseconds(d))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };

        // 1) T < at(v1) → v1 初态（add 返回原样 12 字段）+ version_no=1
        let (got, vn) = b
            .get_memory_as_of(&m.id, &ns(&at(0), -1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(1), "[{name}]");
        assert_eq!(got, m, "[{name}] T < at(v1) 应直取 v1 快照");

        // 2) at(v1) < T < at(v2) → v2 快照（第一次变更后、第二次前）
        let (got, vn) = b
            .get_memory_as_of(&m.id, &ns(&at(0), 1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(2), "[{name}]");
        assert_eq!(got, m2, "[{name}] 区间 (at(v1), at(v2)) 应取 v2 快照");

        // 3) at(v2) < T < at(v3) → v3 快照（第二次变更后、第三次前）
        let (got, vn) = b
            .get_memory_as_of(&m.id, &ns(&at(1), 1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(3), "[{name}]");
        assert_eq!(got, m3, "[{name}] 区间 (at(v2), at(v3)) 应取 v3 快照");

        // 4) T > at(末条) → 当前行（quiet 形态）+ version_no=None
        let (got, vn) = b
            .get_memory_as_of(&m.id, &ns(&at(2), 1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vn, None, "[{name}]");
        assert_eq!(
            got,
            b.get_memory_quiet(&m.id).await.unwrap().unwrap(),
            "[{name}] 当前行路径 = quiet 形态"
        );
        assert_eq!(got, m4, "[{name}]");

        // 5) 边界：T == at(vK) 原串 → v_{K+1}（严格大于语义，at 原串回查）
        let (got, vn) = b.get_memory_as_of(&m.id, &at(0)).await.unwrap().unwrap();
        assert_eq!(
            (vn, got == m2),
            (Some(2), true),
            "[{name}] T == at(v1) → v2"
        );
        let (got, vn) = b.get_memory_as_of(&m.id, &at(1)).await.unwrap().unwrap();
        assert_eq!(
            (vn, got == m3),
            (Some(3), true),
            "[{name}] T == at(v2) → v3"
        );
        let (got, vn) = b.get_memory_as_of(&m.id, &at(2)).await.unwrap().unwrap();
        assert_eq!(
            (vn, got == m4),
            (None, true),
            "[{name}] T == at(末条) → 当前行"
        );

        // 7) 未知 id → None；空 id / 空 at / 纯空白 → Invalid
        assert!(
            b.get_memory_as_of("nope", &at(0)).await.unwrap().is_none(),
            "[{name}] 未知 id → None"
        );
        for (id, t) in [("", at(0).clone()), (m.id.as_str(), String::new())] {
            let err = b.get_memory_as_of(id, &t).await.unwrap_err();
            assert!(
                matches!(
                    err.downcast_ref::<lingtai_types::model::CoreError>(),
                    Some(lingtai_types::model::CoreError::Invalid(_))
                ),
                "[{name}] 空入参应 Invalid（得 {err}）"
            );
        }

        // 8) quiet：快照与当前行两路径都不触 last_accessed_at（touch 后比对）
        b.touch_accessed(std::slice::from_ref(&m.id)).await.unwrap();
        let before = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert!(
            before.last_accessed_at.is_some(),
            "[{name}] 前置：已置已知值"
        );
        let _ = b.get_memory_as_of(&m.id, &at(0)).await.unwrap().unwrap(); // 快照路径
        let _ = b.get_memory_as_of(&m.id, &at(2)).await.unwrap().unwrap(); // 当前行路径
        let after = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(
            before.last_accessed_at, after.last_accessed_at,
            "[{name}] as-of 两路径均不得触 last_accessed_at"
        );

        // 6) rollback 追加快照不打扰旧区间：跨回滚 as-of 正确
        let pre_rollback = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        nap().await;
        let restored = b
            .rollback_memory(&m.id, 1, "human:hjx", None)
            .await
            .unwrap();
        assert_eq!(restored.memory.body, "body-v1", "[{name}]");
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            4,
            "[{name}] rollback 前置态再快照一条"
        );
        let (got, vn) = b
            .get_memory_as_of(&m.id, &ns(&at(0), -1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(1), "[{name}] 回滚后旧区间原样");
        assert_eq!(got, m, "[{name}]");
        // at(末条旧快照) 与 at(v4)=now 之间 → v4 快照（回滚前置态在链）
        let (got, vn) = b
            .get_memory_as_of(&m.id, &ns(&at(2), 1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(4), "[{name}] 回滚前置态应为 v4 快照");
        assert_eq!(got, pre_rollback, "[{name}] v4 快照 = 回滚前当前行");
        // T >= at(v4)（远未来）→ 回滚后当前行
        let (got, vn) = b
            .get_memory_as_of(&m.id, "2999-01-01T00:00:00.000000000Z")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vn, None, "[{name}]");
        assert_eq!(got.body, "body-v1", "[{name}]");
        assert_eq!(
            got.status,
            MemoryStatus::Pending,
            "[{name}] 回滚还原 v1 状态"
        );
    }
}

// ---- dream_state / 向量 ----

// ---- 批 15b A4b：open_proposal_for 查询 + list_conflicts 分页 ----

/// `open_proposal_for`：目标有在席 pending 提案（edit/deprecate 双前缀）
/// → Some(提案行 id)；无 → None；提案归档/批准后 → None。
#[tokio::test]
async fn open_proposal_for_resolves_pending_and_clears_after_archive() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_memory(b.as_ref(), "personal:u1").await;
        assert!(
            b.open_proposal_for(&t.id).await.unwrap().is_none(),
            "[{name}] 无提案 → None"
        );
        let p = b
            .propose_memory_edit(&t.id, &patch_of("提案正文至少十个字符"))
            .await
            .unwrap_or_else(|e| panic!("[{name}] propose: {e}"));
        assert_eq!(
            b.open_proposal_for(&t.id).await.unwrap().as_deref(),
            Some(p.id.as_str()),
            "[{name}] 在席 pending 提案 → 提案行 id"
        );
        // 提案归档（拒绝路径）→ 无在席提案
        b.set_status(&p.id, MemoryStatus::Archived, "test", "reject", None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] archive: {e}"));
        assert!(
            b.open_proposal_for(&t.id).await.unwrap().is_none(),
            "[{name}] 提案归档后 → None"
        );
    }
}

/// 单开互斥与 `open_proposal_for` 只认与目标同 scope 的在席提案：跨 scope 的
/// 伪造提案行（守卫之前的存量）不占互斥、也不被点名；同 scope 的照旧——edit 与
/// deprecate 两族指针各验一遍（两条落库路径各有一个互斥查询）。
#[tokio::test]
async fn proposal_mutex_and_lookup_are_scope_bound() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 一、edit 指针的伪造行：pending、指针指向目标（守卫之前经写面造得出的形态）
        let t = active_memory(b.as_ref(), "personal:u1").await;
        b.add_memory(&NewMemory {
            body: "跨 scope 的伪造提案行正文".into(),
            scope: "personal:u2".into(),
            sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("[{name}] seed forged: {e}"));
        assert!(
            b.open_proposal_for(&t.id).await.unwrap().is_none(),
            "[{name}] 跨 scope 的伪造行不被点名"
        );
        let p = b
            .propose_memory_edit(
                &t.id,
                &patch_of("同 scope 的合法提案正文，长度足够通过校验"),
            )
            .await
            .unwrap_or_else(|e| panic!("[{name}] 伪造行不占互斥：{e}"));
        assert_eq!(p.scope, "personal:u1", "[{name}] 合法提案与目标同 scope");
        assert_eq!(
            b.open_proposal_for(&t.id).await.unwrap().as_deref(),
            Some(p.id.as_str()),
            "[{name}] 同 scope 的在席提案照旧点名"
        );
        // 同 scope 的在席提案照旧互斥（deprecate 也被 edit 挡住）
        assert!(
            b.propose_memory_deprecation(&t.id, "同 scope 在席提案互斥")
                .await
                .is_err(),
            "[{name}] 同 scope 在席 → 互斥"
        );
        // 二、deprecate 指针的伪造行：deprecate 落库路径上的互斥查询同样只认同 scope
        let t2 = active_memory(b.as_ref(), "personal:u1").await;
        b.add_memory(&NewMemory {
            body: "跨 scope 的伪造废弃提案行正文".into(),
            scope: "personal:u2".into(),
            sources: vec![format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{}", t2.id)],
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("[{name}] seed forged deprecate: {e}"));
        assert!(
            b.open_proposal_for(&t2.id).await.unwrap().is_none(),
            "[{name}] 跨 scope 的伪造废弃行不被点名"
        );
        let p2 = b
            .propose_memory_deprecation(&t2.id, "同 scope 的合法废弃提案理由")
            .await
            .unwrap_or_else(|e| panic!("[{name}] 伪造废弃行不占互斥：{e}"));
        assert_eq!(
            p2.scope, "personal:u1",
            "[{name}] 合法废弃提案与目标同 scope"
        );
        assert_eq!(
            b.open_proposal_for(&t2.id).await.unwrap().as_deref(),
            Some(p2.id.as_str()),
            "[{name}] 同 scope 的在席废弃提案照旧点名"
        );
        assert!(
            b.propose_memory_edit(&t2.id, &patch_of("被在席废弃提案挡住的编辑正文"))
                .await
                .is_err(),
            "[{name}] 同 scope 在席废弃提案 → 互斥"
        );
        // 三、指针指向不存在的 id：目标不在场，恒不点名（哪怕伪造行就在目标本该
        // 所在的 scope 里）——点名查询按目标的 scope 收窄
        let ghost = "01GHOSTTARGET0000000000000";
        b.add_memory(&NewMemory {
            body: "指向不存在目标的伪造提案行正文".into(),
            scope: "personal:u1".into(),
            sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{ghost}")],
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("[{name}] seed ghost: {e}"));
        assert!(
            b.open_proposal_for(ghost).await.unwrap().is_none(),
            "[{name}] 目标不在场 → 不点名"
        );
    }
}

/// `list_conflicts` offset 分页：同过滤栈第二页 = 全集去首页。
#[tokio::test]
async fn list_conflicts_offset_pages_deterministically() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 落三条 conflicts（created_at 严格递增——insert 序 = DESC 逆序）
        for i in 0..3u32 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            b.insert_conflict(&lingtai_types::model::NewConflict {
                owner: "alice".into(),
                kind: lingtai_types::model::ConflictKind::OnWriteSuspect,
                left_id: format!("01row{i}"),
                right_id: None,
                evidence: Some(format!("分页证据{i}")),
            })
            .await
            .unwrap_or_else(|e| panic!("[{name}] insert: {e}"));
        }
        let all = b.list_conflicts(None, &[], 10, 0).await.unwrap();
        assert_eq!(all.len(), 3, "[{name}] 全集 3");
        let page = b.list_conflicts(None, &[], 2, 1).await.unwrap();
        assert_eq!(page.len(), 2, "[{name}] limit=2 offset=1 取两行");
        assert_eq!(page[0].id, all[1].id, "[{name}] 第二页首行 = 全集第 2 行");
        assert_eq!(page[1].id, all[2].id, "[{name}] 第二页次行 = 全集第 3 行");
    }
}

/// 存量带逗号 scope 的行（旧版写入）仍可更新：scope 原样带过时不触
/// 逗号禁令；借更新把 scope 换成别的带逗号的值照拒（禁令拦的是新引入）。
#[tokio::test]
async fn update_memory_exempts_carried_over_comma_scope() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let row = b
            .add_memory(&nm_scope("存量带逗号 scope 的行正文", "team:eng"))
            .await
            .unwrap();
        // 直改库模拟旧版写入的存量行（校验拦不住的「历史」）
        match b.backend_name() {
            "sqlite" => {
                let conn = rusqlite::Connection::open(h._dir.path().join("lingtai.db")).unwrap();
                conn.execute(
                    "UPDATE memories SET scope = 'team:eng,ops' WHERE id = ?1",
                    rusqlite::params![row.id],
                )
                .unwrap();
            }
            "postgres" => {
                let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
                let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
                sqlx::query("UPDATE memories SET scope = 'team:eng,ops' WHERE id = $1")
                    .bind(&row.id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            other => panic!("unknown backend {other}"),
        }

        // scope 原样带过 → 照常可更新
        let carried = NewMemory {
            status: row.status.clone(),
            ..nm_scope("存量带逗号 scope 的行正文（已修订）", "team:eng,ops")
        };
        let updated = b
            .update_memory(&row.id, &carried, "human:hjx", "修正正文")
            .await
            .unwrap();
        assert_eq!(
            updated.scope, "team:eng,ops",
            "[{name}] scope 原样带过可更新"
        );
        assert!(
            updated.body.contains("已修订"),
            "[{name}] 正文已改：{}",
            updated.body
        );

        // 借更新换成别的带逗号 scope → 照拒
        let swapped = NewMemory {
            status: row.status.clone(),
            ..nm_scope("再改一次的正文", "team:ops,eng")
        };
        let err = b
            .update_memory(&row.id, &swapped, "human:hjx", "修正正文")
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("scope must not contain ','"),
            "[{name}] 新引入带逗号的 scope 须拒：{msg}"
        );
    }
}
