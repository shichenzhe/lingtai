//! 向量缓存 DAO + scope/knn/时间区间 + trait 对象收口
use super::transcripts::nt;
use super::*;

// ---- 向量缓存 DAO（v5 起落 sqlite-vec vec0 表） ----

#[test]
fn vectors_roundtrip_upsert_and_missing_scan() {
    let s = tmp_store();
    let m1 = s.add_memory(&nm("连接池记忆正文")).unwrap();
    let m2 = s.add_memory(&nm("构建工具记忆正文")).unwrap();
    let m3 = s.add_memory(&nm("无向量记忆正文")).unwrap();

    // 初始：全部缺向量（按 id 升序）
    let missing = s.memories_without_vector(10).unwrap();
    assert_eq!(missing.len(), 3);
    let mut sorted = missing.clone();
    sorted.sort();
    assert_eq!(missing, sorted, "缺向量扫描按 id 升序");

    s.upsert_vector(&m1.id, 2, &[0.99, 0.1]).unwrap();
    s.upsert_vector(&m2.id, 2, &[0.1, 0.99]).unwrap();

    let all = s.get_all_vectors().unwrap();
    assert_eq!(all.len(), 2);
    // vec0 读回 = f32 小端 BLOB 解码原值
    for (id, dim, v) in &all {
        assert_eq!(*dim, 2);
        if id == &m1.id {
            assert_eq!(v, &vec![0.99, 0.1]);
        } else {
            assert_eq!(id, &m2.id);
            assert_eq!(v, &vec![0.1, 0.99]);
        }
    }

    // upsert 覆盖（同 memory_id 同维度整行覆盖；vec0 不支持
    // INSERT OR REPLACE → UPDATE 命中 0 行再 INSERT，Mutex 串行无竞态）
    s.upsert_vector(&m1.id, 2, &[0.0, 0.5]).unwrap();
    let all = s.get_all_vectors().unwrap();
    assert_eq!(all.len(), 2, "覆盖不得新增行");
    let (_, dim, v) = all.iter().find(|(id, ..)| id == &m1.id).unwrap();
    assert_eq!(*dim, 2);
    assert_eq!(v, &vec![0.0, 0.5]);

    // dim 与 vec 长度不符 → 拒绝（防写坏行）
    assert!(s.upsert_vector(&m3.id, 2, &[0.1]).is_err());

    // dim 与库内固定维度不符（SQLite 与 PG 同口径）
    // → 明确报错（v4 时代"同 id 换维度整行覆盖"是单文件实现细节，
    // vec0 表维度固定后不再允许）
    let err = s.upsert_vector(&m3.id, 3, &[0.0, 0.5, 1.0]).unwrap_err();
    assert!(
        format!("{err:#}").contains("dims"),
        "维度不符应明确报错：{err:#}"
    );

    // 缺向量扫描只剩 m3；limit=0 → 空
    assert_eq!(s.memories_without_vector(10).unwrap(), vec![m3.id.clone()]);
    assert!(s.memories_without_vector(0).unwrap().is_empty());
    let _ = m3;
}

/// 测试用的嵌入模型指纹（向量哈希契约面要它；本文件的用例不验指纹语义）。
const VECTOR_FP: &str = "http://127.0.0.1:11434/v1|bge-m3";

/// 向量表自愈：README「换模型重建向量表」路径是 `user_version=5` 已记账但 `mem_vec` 被 DROP → 重开须
/// info 日志 + 按当前 open dims 补建**空表**（而非把 no such table 留给 embed 的回填写入）；原记忆回到
/// 缺向量扫描，`lingtai embed` 直接可回填；带哈希的向量随表没了，哈希行一并清掉（全库回到「来历不明」，与 PG 同态）。
#[test]
fn open_self_heals_dropped_mem_vec() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lingtai.db");
    let m_id = {
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        let mut m0 = nm("自愈前已有记忆");
        m0.status = MemoryStatus::Active;
        let m = s.add_memory(&m0).unwrap();
        // 带哈希的向量：向量表整体重建之后，哈希行也该一并清掉
        assert!(
            s.upsert_vector_if_content(
                &m.id,
                2,
                &[0.6, 0.8],
                m.title.as_deref(),
                &m.body,
                VECTOR_FP
            )
            .unwrap()
        );
        drop(s);
        m.id
    };
    // 换模型重建路径第一步：DROP 向量表（版本账不动——「表缺失但
    // 版本已记账」即自愈判定条件）
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch("DROP TABLE mem_vec").unwrap();
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            v, SQLITE_SCHEMA_VERSION,
            "前置：user_version 已记账（v5+，自愈判定条件）"
        );
    }
    // 换模型 = 换 dims 重开：自愈应按新 dims（3）补建空表，向量 DAO
    // 随即可用（旧代码在此之后的首次向量读写报 no such table）
    let s2 = SqliteStore::open_with_dims(&db, 3).unwrap();
    assert_eq!(
        s2.get_all_vectors().unwrap().len(),
        0,
        "补建的是空表（向量是可重建缓存，由 embed 回填）"
    );
    assert_eq!(
        s2.memories_without_vector(10).unwrap(),
        vec![m_id.clone()],
        "原记忆应回到缺向量扫描（embed 回填入口）"
    );
    {
        let conn = s2.inner.conn.lock().unwrap();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM mem_vec_hash", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "向量表整体重建 = 全库向量都没了：哈希行一并清掉");
    }
    assert!(
        s2.stale_vector_ids(10, VECTOR_FP).unwrap().is_empty(),
        "没有向量也没有哈希：不算掉队"
    );
    // embed 回填写入路径直接走通，且表按新 dims 建
    s2.upsert_vector(&m_id, 3, &[0.1, 0.2, 0.3]).unwrap();
    assert_eq!(s2.get_all_vectors().unwrap().len(), 1);
    // heal→knn e2e：自愈表不止可写——回填后
    // KNN 即在自愈的 vec0 表上命中，完整还原「DROP → 重开 → embed →
    // 检索恢复向量路」的换模型重建链路（与 PG 侧同款断言）
    let hits = s2
        .knn(&[0.1, 0.2, 0.3], 1, &crate::backend::KnnFilter::visible())
        .unwrap();
    assert_eq!(
        hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![m_id.as_str()],
        "自愈补建的 vec0 表上 KNN 应命中回填向量（heal→embed→knn e2e）"
    );
    {
        let c = s2.inner.conn.lock().unwrap();
        let ddl: String = c
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='mem_vec'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            ddl.contains("float[3]"),
            "自愈表应按 open dims（3）建：{ddl}"
        );
    }
}

/// 混合大小写 scope 两态。模型门只放行小写
/// `personal:`/`team:` 前缀，库内混合大小写行只能来自门外直写（历史
/// 数据/旁路 SQL）——语料经白盒 UPDATE 种入。SQLite 的 LIKE 对 ASCII
/// 大小写不敏感，`NOT LIKE 'personal:%'` 会把 `Personal:alice` 误判
/// 私有**过度收口**（对无行用户隐藏，与 PG / 内存版 `strip_prefix`
/// 两面口径相悖）；substr 等值谓词下 `Personal:alice` ≠ personal
/// 前缀 → 可见（非私有），`personal:alice` 小写态照旧收口（他人无行
/// 不可见、本人可见）。与 pg.rs pg_only 版 + 内存版三面同判。
#[test]
fn list_memories_ranged_view_mixed_case_scope_is_not_personal() {
    let s = tmp_store();
    let mut lower = nm("大小写两态锚点：小写正门写入");
    lower.scope = "personal:alice".into();
    let lower = s.add_memory(&lower).unwrap();
    let mut mixed = nm("大小写两态锚点：混合大小写门外直写");
    mixed.scope = "team:x".into();
    let mixed = s.add_memory(&mixed).unwrap();
    {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "UPDATE memories SET scope = 'Personal:alice' WHERE id = ?1",
            [&mixed.id],
        )
        .unwrap();
    }

    let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
    let vis = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&view),
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .unwrap();
    let got: Vec<&str> = vis.iter().map(|m| m.scope.as_str()).collect();
    assert!(
        got.contains(&"Personal:alice"),
        "混合大小写 scope 非 personal 前缀应可见（got {got:?}）"
    );
    assert!(
        !got.contains(&"personal:alice"),
        "小写 personal:alice 无行不可见"
    );
    // SQL 谓词 vs 内存版逐行一致
    for m in &s
        .list_memories(None, None, None, None, None, 10, 0)
        .unwrap()
    {
        assert_eq!(
            vis.iter().any(|v| v.id == m.id),
            view.is_visible(&m.scope),
            "SQL 谓词与内存版对 scope {} 应一致",
            m.scope
        );
    }
    // 对照：小写态本人可见（alice 视角，无 ACL 行）
    let alice = ScopeView::new("alice", Vec::new(), Vec::new(), Vec::new());
    let a_vis = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&alice),
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            10,
            0,
        )
        .unwrap();
    assert!(a_vis.iter().any(|m| m.id == lower.id), "本人 personal 可见");
}

/// scope_acl 自愈——`user_version=6` 已记账但表被 DROP →
/// 重开须 info 日志 + 补建**空表**（数据丢失不恢复——同向量表教义，
/// ACL DAO 随即可用；重开幂等。
#[test]
fn open_self_heals_dropped_scope_acl() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lingtai.db");
    {
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        s.set_acl("team:eng", "alice", Role::Reader).unwrap();
        assert_eq!(s.list_acl().unwrap().len(), 1, "前置：行已落");
        drop(s);
    }
    // DROP 表（版本账不动——「表缺失但版本已记账」即自愈判定条件）
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch("DROP TABLE scope_acl").unwrap();
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：user_version 已记账（v6）");
    }
    // 重开：表缺失但已记账 → 自愈补建空表（而非把 no such table 留给
    // 首次 ACL 读写）
    let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
    assert!(
        s2.list_acl().unwrap().is_empty(),
        "自愈补建的是空表（行不恢复——教义同向量表）"
    );
    s2.set_acl("team:eng", "bob", Role::Writer).unwrap();
    assert_eq!(s2.list_acl().unwrap().len(), 1, "ACL DAO 随即可用");
    // 幂等：再开一次不报错、不丢已补建的行
    drop(s2);
    let s3 = SqliteStore::open_with_dims(&db, 2).unwrap();
    assert_eq!(s3.list_acl().unwrap().len(), 1, "重开幂等（行保留）");
}

/// 批 3（restructure）：v_scope_visible 视图落库与自愈——新库 open 即
/// 建（`IF NOT EXISTS` 进 open 两段共享尾，不占版本号）；现役库（v25
/// 已记账）重开幂等；DROP VIEW 残态重开补建；**user_version 恒 25
/// 不动**（纯增量结构不升版本——迁移折叠后仍是两段共享尾单点）。
#[test]
fn v_scope_visible_created_and_self_heals_without_version_bump() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lingtai.db");
    let view_present = |c: &Connection| -> bool {
        c.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'view' AND name = 'v_scope_visible'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    };
    // 新库：open 即建 + 版本号不因视图占号
    {
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        let conn = s.inner.conn.lock().unwrap();
        assert!(view_present(&conn), "新库 open 应建 v_scope_visible");
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "视图不占版本号（v25 不动）");
    }
    // 现役库重开幂等；DROP VIEW 残态重开补建（视图不携数据，重建零损失）
    let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
    {
        let conn = s2.inner.conn.lock().unwrap();
        assert!(view_present(&conn), "重开幂等（视图在场）");
        drop(conn);
    }
    drop(s2);
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch("DROP VIEW v_scope_visible").unwrap();
        let v: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：DROP VIEW 不动版本账");
    }
    let s3 = SqliteStore::open_with_dims(&db, 2).unwrap();
    {
        let conn = s3.inner.conn.lock().unwrap();
        assert!(view_present(&conn), "DROP 后重开应补建视图（自愈）");
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不升版本号");
    }
}

/// sqlite 轨 9k 终止分支：k=1 时扩窗序列为
/// 1→3→9（cap = 9k = 9）——数十条**全被过滤**的近邻把 9 窗填满时，
/// 扩窗必须停在 9k 上限返回（窗内过滤后仍不足即真不足），不得越过
/// 上限继续扩窗（无上限即潜在全库扫描）。对照：过滤项只占 2 个近邻
/// 时 k=1 照常扩窗召回窗口外的合格项（终止分支不吞正常召回）。
#[test]
fn knn_9k_window_terminates_when_all_filtered() {
    let s = tmp_store();
    let query = [0.95f32, 0.15];

    // 40 条全滤行：scope=team:eng（对 personal:hjx 过滤不可见），向量
    // 全部贴近查询——占据距离序前 40 位
    for i in 0..40 {
        let mut filler = nm(&format!("全滤填充正文编号{i:02}：连接池主题"));
        filler.scope = "team:eng".into();
        let m = s.add_memory(&filler).unwrap();
        s.upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
            .unwrap();
    }
    // 唯一合格项：scope=personal:hjx、active，向量远（距离序约第 41 位）
    let mut qual = nm("合格正文：饮食与运动记录");
    qual.status = MemoryStatus::Active;
    let qualified = s.add_memory(&qual).unwrap();
    s.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();

    let f = crate::backend::KnnFilter {
        scope: Some(vec!["personal:hjx".into()]),
        ..crate::backend::KnnFilter::visible()
    };
    // k=1：1→3→9 三轮扩窗内全为过滤项 → 停在 9k 上限返回空集
    let hits = s.knn(&query, 1, &f).unwrap();
    assert!(
        hits.is_empty(),
        "9k 窗内全被过滤即真不足：应终止返回空集，实际 {hits:?}"
    );

    // 对照（独立库）：过滤项只占 2 个近邻、合格项在第 3 位——k=1 扩窗
    // 1→3 即召回窗口外合格项（终止分支不吞正常扩窗召回）
    let s2 = tmp_store();
    for i in 0..2 {
        let mut filler = nm(&format!("对照填充正文{i}"));
        filler.scope = "team:eng".into();
        let m = s2.add_memory(&filler).unwrap();
        s2.upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
            .unwrap();
    }
    let mut qual = nm("对照合格正文：深夜运维记录");
    qual.status = MemoryStatus::Active;
    let qualified = s2.add_memory(&qual).unwrap();
    s2.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();
    let hits = s2.knn(&query, 1, &f).unwrap();
    assert_eq!(
        hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![qualified.id.as_str()],
        "窗外合格项应经扩窗召回（对照：正常扩窗不受 9k 终止影响）"
    );
}

// ---- scope 尾星前缀——列表/可见列表/knn 候选三面 ----

/// 前缀语料播种：team:eng 父 + 两子 + team:ops 兄弟 + personal:alice +
/// personal:bob（bob 视角用），返回 body→scope 对照表。
fn seed_scopes(s: &SqliteStore) -> Vec<(&'static str, String)> {
    let plan = [
        ("父", "team:eng"),
        ("子后端", "team:eng:be"),
        ("子前端", "team:eng:fe"),
        ("兄弟", "team:ops"),
        ("他人", "personal:alice"),
        ("本人", "personal:bob"),
    ];
    plan.iter()
        .map(|(tag, sc)| {
            let mut m = nm(&format!("前缀列表正文{tag}"));
            m.scope = (*sc).into();
            m.status = MemoryStatus::Active;
            let mem = s.add_memory(&m).unwrap();
            ((*tag), mem.id)
        })
        .collect()
}

/// 列表前缀：`team:eng*` 命中父+子树、兄弟不命中；纯星 Invalid；
/// 可见列表（行级 ACL 与前缀正交组合，preflight A2）：前缀扩候选、
/// 逐行照判——bob 视角 `personal:*` 只见 personal:bob（alice 不可见）。
#[test]
fn list_scope_prefix_and_visible_combination() {
    let s = tmp_store();
    seed_scopes(&s);

    let ids_of = |ms: Vec<Memory>| -> usize { ms.len() };

    // 前缀：父 + 两子 = 3
    let got = s
        .list_memories(
            None,
            None,
            Some(&["team:eng*".to_string()][..]),
            None,
            None,
            100,
            0,
        )
        .unwrap();
    assert_eq!(ids_of(got), 3, "team:eng* = 父 + 子树");
    // 精确（无星）行为零漂移
    let got = s
        .list_memories(
            None,
            None,
            Some(&["team:eng".to_string()][..]),
            None,
            None,
            100,
            0,
        )
        .unwrap();
    assert_eq!(ids_of(got), 1);
    // 纯星 → Invalid
    let err = s
        .list_memories(None, None, Some(&["*".to_string()][..]), None, None, 100, 0)
        .unwrap_err();
    assert!(
        err.downcast_ref::<CoreError>().is_some(),
        "纯星应为 CoreError：{err:#}"
    );

    // 可见列表 + 前缀组合：bob 视角 `personal:*`——前缀扩候选到两条
    // personal，行级谓词逐行照判 → 只见 personal:bob
    let view = ScopeView::new("bob", vec![], Vec::new(), Vec::new());
    let got = s
        .list_memories_ranged(
            None,
            None,
            Some(&["personal:*".to_string()][..]),
            None,
            None,
            None,
            Some(&view),
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap();
    let scopes: Vec<&str> = got.iter().map(|m| m.scope.as_str()).collect();
    assert_eq!(scopes, vec!["personal:bob"], "前缀扩候选 + ACL 逐行照判");

    // bob 视角 `team:eng*`：非 personal 全可见（行级不收口）
    let got = s
        .list_memories_ranged(
            None,
            None,
            Some(&["team:eng*".to_string()][..]),
            None,
            None,
            None,
            Some(&view),
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap();
    assert_eq!(ids_of(got), 3);
}

/// knn 候选前缀：近邻填充项在 team:ops、合格项在 team:eng:be（查询
/// 贴近填充）——scope 前缀 `team:eng*` 下填充被滤、子树合格项召回。
#[test]
fn knn_scope_prefix_filters_candidates() {
    let s = tmp_store();
    for i in 0..2 {
        let mut filler = nm(&format!("knn 前缀填充正文{i}"));
        filler.scope = "team:ops".into();
        filler.status = MemoryStatus::Active;
        let m = s.add_memory(&filler).unwrap();
        s.upsert_vector(&m.id, 2, &[0.9, 0.2]).unwrap();
    }
    let mut qual = nm("knn 前缀合格正文：深夜运维");
    qual.scope = "team:eng:be".into();
    qual.status = MemoryStatus::Active;
    let qualified = s.add_memory(&qual).unwrap();
    s.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();

    let query = [0.9f32, 0.2];
    let f = crate::backend::KnnFilter {
        type_: None,
        scope: Some(vec!["team:eng*".into()]),
        statuses: vec![MemoryStatus::Active],
    };
    let hits = s.knn(&query, 3, &f).unwrap();
    assert_eq!(
        hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![qualified.id.as_str()],
        "前缀滤掉 team:ops 填充、召回 team:eng:be 合格项"
    );

    // 纯星 → Invalid（knn 面同 400 语义）
    let f = crate::backend::KnnFilter {
        type_: None,
        scope: Some(vec!["*".into()]),
        statuses: vec![MemoryStatus::Active],
    };
    assert!(s.knn(&query, 3, &f).is_err());
}

// ---- created_at 时间区间（列表下推 + knn 候选过滤） ----

/// 时间语料播种：按插入序落 5 条——甲(team:eng:be/active)、乙(team:ops/
/// active)、丙(personal:alice/active)、丁(personal:bob/active)、戊
/// (team:eng:be/pending)——返回 (tag, id, created_at) 按插入序；插入序 =
/// created_at 严格升序作前置断言（now_rfc3339 纳秒分辨率 + 逐条 SQL
/// 往返隔开）。
fn seed_times(s: &SqliteStore) -> Vec<(&'static str, String, String)> {
    let plan = [
        ("a", "team:eng:be", MemoryStatus::Active),
        ("b", "team:ops", MemoryStatus::Active),
        ("c", "personal:alice", MemoryStatus::Active),
        ("d", "personal:bob", MemoryStatus::Active),
        ("e", "team:eng:be", MemoryStatus::Pending),
    ];
    let mut out = Vec::new();
    for (tag, sc, st) in plan {
        let mut m = nm(&format!("时间列表正文{tag}"));
        m.scope = sc.into();
        m.status = st;
        let mem = s.add_memory(&m).unwrap();
        out.push((tag, mem.id, mem.created_at));
    }
    for w in out.windows(2) {
        assert!(w[0].2 < w[1].2, "前置：插入序 = created_at 严格升序");
    }
    out
}

/// 闭区间边界（since/until = created_at 恰好命中）+ 跨时区等价
/// （+08:00 与 Z 同时刻同结果集）+ 分页在时间过滤下精确（LIMIT/OFFSET
/// 在谓词过滤后的行集上取）。
#[test]
fn list_time_range_closed_boundaries_pagination_and_tz_equivalence() {
    let s = tmp_store();
    let seed = seed_times(&s);
    let created_of =
        |tag: &str| -> String { seed.iter().find(|(t, _, _)| *t == tag).unwrap().2.clone() };
    let tags_of = |ms: &[Memory]| -> Vec<&str> {
        let mut v: Vec<&str> = ms
            .iter()
            .map(|m| seed.iter().find(|(_, id, _)| *id == m.id).unwrap().0)
            .collect();
        v.sort_unstable();
        v
    };
    let list = |r: &crate::backend::TimeRange, limit: u32, offset: u32| {
        s.list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            limit,
            offset,
        )
        .unwrap()
    };

    // since = b的 created_at：闭区间下界恰好命中b（a更早被剔）
    let r = TimeRange::parse_opt(Some(created_of("b").as_str()), None)
        .unwrap()
        .unwrap();
    assert_eq!(tags_of(&list(&r, 100, 0)), vec!["b", "c", "d", "e"]);

    // until = b的 created_at：闭区间上界恰好命中b（之后全被剔）
    let r_until = TimeRange::parse_opt(None, Some(created_of("b").as_str()))
        .unwrap()
        .unwrap();
    assert_eq!(tags_of(&list(&r_until, 100, 0)), vec!["a", "b"]);

    // 双界夹bc
    let r_both = TimeRange::parse_opt(
        Some(created_of("b").as_str()),
        Some(created_of("c").as_str()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(tags_of(&list(&r_both, 100, 0)), vec!["b", "c"]);

    // 跨时区等价：b时刻改写成 +08:00 表达 → 同一结果集
    let cst_str = chrono::DateTime::parse_from_rfc3339(&created_of("b"))
        .unwrap()
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    assert!(cst_str.ends_with("+08:00"), "前置：已换算 +08:00 形态");
    let r_cst = TimeRange::parse_opt(Some(cst_str.as_str()), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        tags_of(&list(&r_cst, 100, 0)),
        tags_of(&list(&r, 100, 0)),
        "+08:00 与 Z 同时刻命中同一行集"
    );

    // 分页精确：since=b 的行集按 modified_at DESC = [e,d,c,b]，
    // limit=2 offset=1 → [d,c]（tags_of 按字节序归一为 [c,d]）
    let page = list(&r, 2, 1);
    let tags = tags_of(&page);
    assert_eq!(tags, vec!["c", "d"], "时间过滤后的分页窗口");

    // None 区间 = 原语义零漂移（全量 5 条）
    let got = s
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
        .unwrap();
    assert_eq!(got.len(), 5);
}

/// 时间区间与 scope 前缀 / status / 行级 ACL 的 AND 组合（与尾星/
/// 过滤栈正交叠加）。
#[test]
fn list_time_range_combines_scope_status_and_acl() {
    let s = tmp_store();
    let seed = seed_times(&s);
    let created_of =
        |tag: &str| -> String { seed.iter().find(|(t, _, _)| *t == tag).unwrap().2.clone() };
    let tags_of = |ms: &[Memory]| -> Vec<&str> {
        let mut v: Vec<&str> = ms
            .iter()
            .map(|m| seed.iter().find(|(_, id, _)| *id == m.id).unwrap().0)
            .collect();
        v.sort_unstable();
        v
    };
    let r = TimeRange::parse_opt(Some(created_of("b").as_str()), None)
        .unwrap()
        .unwrap();

    // scope 前缀 + since：team:eng* 子树内 ≥b → 只剩e（a在界外）
    let got = s
        .list_memories_ranged(
            None,
            None,
            Some(&["team:eng*".to_string()][..]),
            None,
            None,
            None,
            None,
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap();
    assert_eq!(tags_of(&got), vec!["e"]);

    // + status=Active：e是 pending → 空
    let got = s
        .list_memories_ranged(
            None,
            Some(&MemoryStatus::Active),
            Some(&["team:eng*".to_string()][..]),
            None,
            None,
            None,
            None,
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap();
    assert!(got.is_empty());

    // status=Pending + since：只e
    let got = s
        .list_memories_ranged(
            None,
            Some(&MemoryStatus::Pending),
            None,
            None,
            None,
            None,
            None,
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap();
    assert_eq!(tags_of(&got), vec!["e"]);

    // 行级 ACL（bob 视角，无显式行）+ since：c(personal:alice)不可见
    let view = ScopeView::new("bob", vec![], Vec::new(), Vec::new());
    let got = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&view),
            Some(&r),
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap();
    assert_eq!(tags_of(&got), vec!["b", "d", "e"]);
}

/// NOT 排除语料：4 条 type/scope 交错（与双后端语料
/// 同构——episodic/team:a、semantic/team:b:c、procedural/project:x、
/// feedback/personal:hjx，全 active），返回 (tag, id)。
fn seed_not_filter(s: &SqliteStore) -> Vec<(&'static str, String)> {
    let plan = [
        ("a", MemoryType::Episodic, "team:a"),
        ("b", MemoryType::Semantic, "team:b:c"),
        ("c", MemoryType::Procedural, "project:x"),
        ("d", MemoryType::Feedback, "personal:hjx"),
    ];
    let mut out = Vec::new();
    for (tag, t, sc) in plan {
        let mut m = nm(&format!("NOT过滤正文{tag}，内容互异"));
        m.type_ = t;
        m.scope = sc.into();
        m.status = MemoryStatus::Active;
        let mem = s.add_memory(&m).unwrap();
        out.push((tag, mem.id));
    }
    out
}

/// NOT 排除下推（sqlite 面）——`type NOT IN` / scope 段
/// 列表 OR 的否定外裹 `NOT (…)`（前缀段 `substr(scope,1,窗宽)=前缀`
/// 同正面口径）/ 与正面过滤跨字段 AND / 全排空结果 / 否定空列表
/// 恒不排除 / not_scope 纯星段 Invalid（段语法沿正面规则）。
#[test]
fn list_not_filter_type_scope_and_combination() {
    let s = tmp_store();
    let seed = seed_not_filter(&s);
    let tags_of = |ms: &[Memory]| -> Vec<&str> {
        let mut v: Vec<&str> = ms
            .iter()
            .map(|m| seed.iter().find(|(_, id)| *id == m.id).unwrap().0)
            .collect();
        v.sort_unstable();
        v
    };
    let list = |types: Option<&[MemoryType]>,
                scopes: Option<&[String]>,
                not_types: Option<&[MemoryType]>,
                not_scopes: Option<&[String]>| {
        s.list_memories_ranged(
            types,
            None,
            scopes,
            not_types,
            not_scopes,
            None,
            None,
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap()
    };

    // not_type=[episodic] → 排除 a → {b,c,d}
    let got = list(None, None, Some(&[MemoryType::Episodic]), None);
    assert_eq!(tags_of(&got), vec!["b", "c", "d"], "type NOT IN 排除");

    // not_scope=[team:*] 前缀段 → 排除 team 子树 {a,b} → {c,d}
    let got = list(None, None, None, Some(&["team:*".to_string()][..]));
    assert_eq!(tags_of(&got), vec!["c", "d"], "scope NOT 前缀段排除");

    // not_scope 精确段 → 排除单点 b → {a,c,d}
    let got = list(None, None, None, Some(&["team:b:c".to_string()][..]));
    assert_eq!(tags_of(&got), vec!["a", "c", "d"], "scope NOT 精确段排除");

    // 正面 scope=[team:*] × not_scope=[team:b*] 跨字段 AND → {a}
    let got = list(
        None,
        Some(&["team:*".to_string()][..]),
        None,
        Some(&["team:b*".to_string()][..]),
    );
    assert_eq!(tags_of(&got), vec!["a"], "正面×NOT 跨字段 AND");

    // 全排（not_type 覆盖全部 / not_scope 覆盖全子树）→ 空
    let got = list(
        None,
        None,
        Some(&[
            MemoryType::Episodic,
            MemoryType::Semantic,
            MemoryType::Procedural,
            MemoryType::Feedback,
        ]),
        None,
    );
    assert!(got.is_empty(), "not_type 全排空结果");
    let got = list(
        None,
        None,
        None,
        Some(
            &[
                "team:*".to_string(),
                "project:*".to_string(),
                "personal:*".to_string(),
            ][..],
        ),
    );
    assert!(got.is_empty(), "not_scope 全排空结果");

    // 否定空列表 = 恒不排除（与正面空列表恒假互为镜像）
    let got = list(None, None, Some(&[]), Some(&[]));
    assert_eq!(tags_of(&got).len(), 4, "否定空集恒不排除");

    // not_scope 纯星段 → Invalid（段语法沿正面规则上抛）
    let err = s
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            Some(&["*".to_string()][..]),
            None,
            None,
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "not_scope 纯星应 Invalid：{err:#}"
    );
}

/// knn 时间过滤：近邻填充项早于 since（界外）、合格项晚于 since 且向量
/// 更远——k=1 扩窗内填充被时间谓词剔、合格项召回（over-fetch 形状与
/// 同教义）；until 早于一切行 → 空；无区间零漂移。
#[test]
fn knn_time_range_filters_candidates() {
    let s = tmp_store();
    let mut earliest = String::new();
    for i in 0..2 {
        let mut m = nm(&format!("knn 时间填充正文{i}"));
        m.status = MemoryStatus::Active;
        let mem = s.add_memory(&m).unwrap();
        if i == 0 {
            earliest = mem.created_at.clone();
        }
        s.upsert_vector(&mem.id, 2, &[0.9, 0.2]).unwrap();
    }
    let mut qual = nm("knn 时间合格正文：深夜运维");
    qual.status = MemoryStatus::Active;
    let qualified = s.add_memory(&qual).unwrap();
    s.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();

    let query = [0.9f32, 0.2];
    let f = crate::backend::KnnFilter::visible();
    // since = 合格项 created_at：填充项（更早）被剔，k=1 扩窗后召回合格项
    let r = TimeRange::parse_opt(Some(qualified.created_at.as_str()), None)
        .unwrap()
        .unwrap();
    let hits = s.knn_ranged(&query, 1, &f, Some(&r)).unwrap();
    assert_eq!(
        hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![qualified.id.as_str()],
        "时间谓词剔填充、召回界内合格项"
    );

    // until = 最早行前 1 秒 → 空集
    let before_all = (chrono::DateTime::parse_from_rfc3339(&earliest).unwrap()
        - chrono::TimeDelta::seconds(1))
    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let r = TimeRange::parse_opt(None, Some(before_all.as_str()))
        .unwrap()
        .unwrap();
    let hits = s.knn_ranged(&query, 3, &f, Some(&r)).unwrap();
    assert!(hits.is_empty(), "全行界外应空：{hits:?}");

    // 无区间零漂移：knn 原语义（填充占前二，合格项不入 top-2）
    let hits = s.knn(&query, 2, &f).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(!hits.iter().any(|(id, _)| *id == qualified.id));
}

// ---- trait 对象收口烟囱（收口成立的证据，非新行为断言） ----

/// 装箱为 `Arc<dyn StoreBackend>` 后经 dyn 派发 + 阻塞池桥接走通
/// 写→读→条件更新→版本链全链路（语义断言与同步路径既有测试同款）。
#[tokio::test]
async fn backend_trait_object_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let backend: std::sync::Arc<dyn StoreBackend> =
        Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let m = backend.add_memory(&nm("trait 对象收口烟囱")).await.unwrap();
    assert_eq!(
        backend.get_memory(&m.id).await.unwrap().unwrap().body,
        "trait 对象收口烟囱"
    );
    let mut upd = nm("trait 对象更新");
    upd.body = "trait 对象更新".into();
    let m2 = backend
        .update_memory(&m.id, &upd, "human:hjx", "trait 烟囱")
        .await
        .unwrap();
    assert_eq!(m2.body, "trait 对象更新");
    let vs = backend.list_versions(&m.id).await.unwrap();
    assert_eq!(vs.len(), 1, "update 应落一条版本快照");
    // 独立句柄（Clone 共享同一连接）与原句柄看到同一数据
    let cloned: std::sync::Arc<dyn StoreBackend> = {
        // 经 Concrete 句柄克隆后再装箱，证明共享连接而非重开库
        let s = SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        let shared = s.clone();
        drop(s);
        Arc::new(shared) as std::sync::Arc<dyn StoreBackend>
    };
    assert_eq!(
        cloned
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .len(),
        1
    );
}

/// trait 面的转录 upsert 与快照导出（补齐上例未触达的方法组抽样）。
#[tokio::test]
async fn backend_trait_object_transcript_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let backend: std::sync::Arc<dyn StoreBackend> =
        Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let t = backend
        .upsert_transcript_tristate_timed(&nt("s1", "trait 转录全量"), None)
        .await
        .unwrap()
        .record;
    assert_eq!(t.id.len(), 26);
    assert_eq!(
        backend
            .get_transcript(&t.id)
            .await
            .unwrap()
            .unwrap()
            .content,
        "trait 转录全量"
    );
    let snap = dir.path().join("snap.db");
    backend.snapshot_to(&snap).await.unwrap();
    assert!(snap.is_file(), "快照文件应落盘");
}

// ---- dims 漂移启动 warn（批 15b C2）----

/// tracing 缓冲 writer（dream tests 同款手法）：set_default 线程局部
/// subscriber，同线程 test 下 open 期 warn 照进缓冲。
#[derive(Clone)]
struct WarnBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for WarnBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for WarnBuf {
    type Writer = WarnBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// 配置 dims 与库内 vec0 表维度不一致 → open 时 warn 一次（不阻断，
/// 库内维度照旧是事实源）；一致时 silent。
#[test]
fn reopen_with_different_dims_warns_once_and_keeps_store_dims() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lingtai.db");
    // 建库：dims=2
    {
        let s = SqliteStore::open_with_dims(&path, 2).unwrap();
        assert_eq!(s.inner.dims, 2);
    }
    // 漂移重开：配置 8、库内 2 → warn + 事实源仍是 2
    let buf = WarnBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let s = SqliteStore::open_with_dims(&path, 8).unwrap();
    drop(_guard);
    assert_eq!(s.inner.dims, 2, "库内维度仍是事实源（既有行为零漂移）");
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("dims mismatch") && log.contains("store=2"),
        "漂移 open 应 warn 且带库内维度：{log}"
    );

    // 一致重开：silent（无 warn）
    let buf2 = WarnBuf(Default::default());
    let sub2 = tracing_subscriber::fmt()
        .with_writer(buf2.clone())
        .with_ansi(false)
        .finish();
    let _guard2 = tracing::subscriber::set_default(sub2);
    let _s = SqliteStore::open_with_dims(&path, 2).unwrap();
    drop(_guard2);
    let log2 = String::from_utf8(buf2.0.lock().unwrap().clone()).unwrap();
    assert!(
        !log2.contains("dims mismatch"),
        "一致 open 不得刷漂移 warn：{log2}"
    );
}

/// 哈希表自愈：`mem_vec_hash` 被 DROP（版本账不动）→ 重开补建空表；此时既有向量
/// 一律按「无哈希」处理——掉队扫描不报它们。
#[test]
fn open_self_heals_dropped_mem_vec_hash() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lingtai.db");
    {
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        let mut m0 = nm("哈希自愈前已有记忆");
        m0.status = MemoryStatus::Active;
        let m = s.add_memory(&m0).unwrap();
        assert!(
            s.upsert_vector_if_content(
                &m.id,
                2,
                &[0.6, 0.8],
                m.title.as_deref(),
                &m.body,
                VECTOR_FP
            )
            .unwrap()
        );
        drop(s);
    }
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch("DROP TABLE mem_vec_hash").unwrap();
    }
    let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
    assert_eq!(s2.get_all_vectors().unwrap().len(), 1, "向量表不动");
    assert!(
        s2.stale_vector_ids(10, VECTOR_FP).unwrap().is_empty(),
        "补建的是空哈希表：既有向量按无哈希处理"
    );
}

/// purge 删记忆行时哈希行连带清（FK CASCADE）：不留无主的哈希行。
#[test]
fn purge_cascades_vector_hash_rows() {
    let s = tmp_store();
    let mut m0 = nm("带哈希向量的记忆");
    m0.status = MemoryStatus::Active;
    let m = s.add_memory(&m0).unwrap();
    assert!(
        s.upsert_vector_if_content(
            &m.id,
            2,
            &[0.6, 0.8],
            m.title.as_deref(),
            &m.body,
            VECTOR_FP
        )
        .unwrap()
    );
    {
        let conn = s.inner.conn.lock().unwrap();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM mem_vec_hash", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "夹具前提：哈希行已落");
    }
    let counts = s
        .purge_user_data("hjx", PurgeScope::Memories, "human:admin")
        .unwrap();
    assert_eq!(counts.vectors, 1, "夹具前提：向量行被清");
    let conn = s.inner.conn.lock().unwrap();
    let n: i64 = conn
        .query_row("SELECT count(*) FROM mem_vec_hash", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "哈希行随记忆行连带清");
}

/// 升级须知的 SQLite 配方锁（docs/deployment.zh-CN.md §4.3）：停在 v31 的库（码表不在、
/// 版本账 31）被最低版本门拒开；按配方补建 `login_codes`、把 `user_version` 记到 32 之后
/// 新二进制可用、表在场、升级前的向量行还在且按来历不明处理。配方里的 DDL 与
/// `migrate_v32` 的建表语句一致——那边改了这里先红。
#[test]
fn hand_recipe_books_a_v31_library_to_v32() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lingtai.db");
    {
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        let m = s.add_memory(&nm("升级前就有的记忆")).unwrap();
        s.upsert_vector(&m.id, 2, &[0.6, 0.8]).unwrap();
        drop(s);
        let c = Connection::open(&db).unwrap();
        c.execute_batch("DROP TABLE login_codes; PRAGMA user_version = 31;")
            .unwrap();
    }
    // 停在 v31：拒开（报错点名「库 schema 版本过旧」）
    let err = SqliteStore::open_with_dims(&db, 2)
        .err()
        .expect("v31 库应被最低版本门拒开")
        .to_string();
    assert!(err.contains("库 schema 版本过旧"), "{err}");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS login_codes (
      id TEXT PRIMARY KEY,
      code_hash TEXT NOT NULL UNIQUE,
      username TEXT NOT NULL,
      cookie_value TEXT NOT NULL,
      path_prefix TEXT NOT NULL,
      expires_at TEXT NOT NULL,
      used_at TEXT,
      created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_login_codes_open ON login_codes(code_hash) WHERE used_at IS NULL;
    PRAGMA user_version = 32;",
        )
        .unwrap();
    }
    let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
    assert!(
        table_exists(&s2.inner.conn.lock().unwrap(), "mem_vec_hash").unwrap(),
        "配方补建的表在场"
    );
    let version: i64 = s2
        .inner
        .conn
        .lock()
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, SQLITE_SCHEMA_VERSION, "配方记的版本与常量一致");
    assert_eq!(s2.get_all_vectors().unwrap().len(), 1, "升级前的向量行还在");
    assert!(
        s2.stale_vector_ids(10, VECTOR_FP).unwrap().is_empty(),
        "升级前的向量没有哈希：按来历不明处理"
    );
}

/// 掉队扫描按 id 游标分块取行（只在取一块时持连接锁，重算哈希在锁外）：块边界上的
/// 行不丢不重、末尾不满一块的那段也走到。掉队行落在首行、块末、下一块首、其相邻行、
/// 第二块末与其后一行、末行——游标 `>` 的差一、只扫第一块都在这些位置上露出来。
#[test]
fn stale_scan_pages_across_chunk_boundaries() {
    let s = tmp_store();
    let c = crate::sqlite::retrieval::STALE_SCAN_CHUNK;
    let n = 2 * c + 3;
    // ULID 形态的定长 id：播种序 = id 升序
    let ids: Vec<String> = (0..n).map(|i| format!("01{i:024X}")).collect();
    let stale = [0, c - 1, c, c + 1, 2 * c - 1, 2 * c, n - 1];
    {
        let conn = s.inner.conn.lock().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for (i, id) in ids.iter().enumerate() {
            let body = format!("分块扫描正文 {i}");
            tx.execute(
                "INSERT INTO memories (id, type, scope, title, body, status, created_at, modified_at)
                 VALUES (?1, 'episodic', 'team:s', '分块标题', ?2, 'active',
                         '2026-12-23T00:00:00Z', '2026-12-23T00:00:00Z')",
                params![id, body],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO mem_vec_hash (memory_id, content_hash) VALUES (?1, ?2)",
                params![id, crate::backend::content_hash(Some("分块标题"), &body)],
            )
            .unwrap();
        }
        for &i in &stale {
            tx.execute(
                "UPDATE memories SET body = body || '（已改）' WHERE id = ?1",
                params![&ids[i]],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    let want: Vec<String> = stale.iter().map(|&i| ids[i].clone()).collect();
    assert_eq!(
        s.stale_vector_ids(usize::MAX, VECTOR_FP).unwrap(),
        want,
        "块边界上的掉队行不丢不重，按 id 升序"
    );
    assert_eq!(
        s.stale_vector_ids(3, VECTOR_FP).unwrap(),
        want[..3].to_vec(),
        "limit 截断照旧"
    );
}
