//! memories 核心（CRUD/TTL/untrusted 门/版本快照/touch）
use super::transcripts::nt;
use super::*;

#[test]
fn tmp_store_drop_leaves_no_residue() {
    let s = tmp_store();
    s.add_memory(&nm("残留断言")).unwrap();
    let dir = s._dir.path().to_path_buf();
    let db = dir.join("lingtai.db");
    assert!(db.exists(), "前置：库与边车在目录内");
    drop(s);
    assert!(
        !dir.exists(),
        "TmpStore drop 应连带清除库文件与 -wal/-shm 边车（内联 NamedTempFile 路径会漏边车对）"
    );
}

#[test]
fn roundtrip_memory() {
    let s = tmp_store();
    let m = s.add_memory(&nm("会话中敲定 X 方案")).unwrap();
    assert_eq!(m.id.len(), 26); // ULID
    let got = s.get_memory(&m.id).unwrap().unwrap();
    assert_eq!(got.body, "会话中敲定 X 方案");
    assert!(got.last_accessed_at.is_some());
}

/// TTL 语义总测（记忆级 TTL）：带 TTL 过期行从列表
/// exclude_expired 面隐身 / include 面可见；永续行零漂移；get 单条
/// 带字段直取（不滤）；归一工具合法/非法双臂；v21 列在基线 DDL
/// （tmp_store 全新库 = DDL 路径）与迁移路径（低版本库升级）双验。
#[tokio::test]
async fn memory_ttl_semantics() {
    let s = tmp_store();
    let past = "2020-01-01T00:00:00Z"; // 已过期（任何现实 now 之前）
    let future = "2099-01-01T00:00:00Z";
    // 三行：过期 / 未到期 / 永续
    let mut expired = nm("过期临时偏好");
    expired.expires_at = Some(crate::backend::normalize_expires_at(past).unwrap());
    let mut live = nm("未到期临时偏好");
    live.expires_at = Some(crate::backend::normalize_expires_at(future).unwrap());
    let forever = nm("永续记忆");
    let e = s.add_memory(&expired).unwrap();
    let l = s.add_memory(&live).unwrap();
    let f = s.add_memory(&forever).unwrap();
    // 写入归一：+08:00 偏移归 UTC Z 定长串（与库内时间列同形）
    assert_eq!(
        l.expires_at.as_deref(),
        Some("2099-01-01T00:00:00.000000000Z"),
        "expires_at 落库归一 UTC Z 纳秒定长"
    );
    // get 单条：带字段直取（TTL = 检索不可见而非不存在）
    let got = s.get_memory(&e.id).unwrap().unwrap();
    assert_eq!(
        got.expires_at.as_deref(),
        Some("2020-01-01T00:00:00.000000000Z")
    );
    // 列表：exclude_expired=true（REST 缺省）→ 过期行隐身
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
        .unwrap();
    let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
    assert!(!ids.contains(&e.id.as_str()), "过期行 exclude 面隐身");
    assert!(ids.contains(&l.id.as_str()) && ids.contains(&f.id.as_str()));
    // 列表：exclude_expired=false（dream/watch 全量面）→ 全可见（零漂移）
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
        .unwrap();
    assert_eq!(all.len(), 3, "全量面不过滤");
    // 归一工具非法臂：非 RFC3339 → Invalid（写入面 fail-fast 400）
    assert!(crate::backend::normalize_expires_at("not-a-time").is_err());
    assert!(
        crate::backend::normalize_expires_at("2099-01-01T00:00:00").is_err(),
        "无时区形态拒绝（与 since/until 同口径）"
    );
}

/// v21 结构自愈：memories TTL 面（与 pg
/// `pg_memories_ttl_self_heal` 同口径，v22 自愈同房式）：
/// `user_version` 已记账（=链尾）但 memories.expires_at 列与
/// idx_memories_ttl 被 DROP（SQLite 3.35+ DROP COLUMN 残态；列在部分
/// 索引的 WHERE 里，须**先 DROP INDEX 再 DROP COLUMN**——反序报
/// "error in index … after drop column"）→ 重开自愈补列补部分索引
/// （migrate_v21 幂等重放）；版本账不动、既有行不动（TTL 位随列去、
/// 补列恒 NULL = 回永续）；自愈后新写 TTL 记忆照常（归一 + exclude
/// 面语义完整）。
#[tokio::test]
async fn memories_ttl_self_heal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lingtai.db");
    let (forever_id, ttl_id) = {
        let s = SqliteStore::open_with_dims(&path, 2).unwrap();
        let forever = s.add_memory(&nm("自愈前的永续记忆")).unwrap();
        let mut ttl = nm("自愈前的 TTL 记忆");
        ttl.expires_at =
            Some(crate::backend::normalize_expires_at("2099-01-01T00:00:00Z").unwrap());
        let ttl_row = s.add_memory(&ttl).unwrap();
        let conn = s.inner.conn.lock().unwrap();
        // 环境核验（spec §T7 出口）：DROP COLUMN 需 sqlite ≥3.35
        //（rusqlite bundled 恒满足）；打印入档测试输出便于追溯
        let ver: String = conn
            .query_row("SELECT sqlite_version()", [], |r| r.get(0))
            .unwrap();
        eprintln!("info: sqlite {ver}（v21 自愈用例 DROP COLUMN 需 ≥3.35）");
        conn.execute_batch(
            "DROP INDEX idx_memories_ttl;
             ALTER TABLE memories DROP COLUMN expires_at;",
        )
        .unwrap();
        // user_version 保持链尾（已记账残态——自愈面，非迁移面）。
        // 前置自证：残态成立（PRAGMA table_info 列真缺席——重开补回
        // 才可归因自愈分支）
        assert!(
            !column_exists(&conn, "memories", "expires_at").unwrap(),
            "前置：DROP 后 memories.expires_at 缺席"
        );
        (forever.id, ttl_row.id)
    };
    // 重开：列缺失但已记账 → migrate_v21 自愈补列补索引
    let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
    let conn = s2.inner.conn.lock().unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, SQLITE_SCHEMA_VERSION, "自愈不动版本账");
    assert!(
        column_exists(&conn, "memories", "expires_at").unwrap(),
        "自愈补回 memories.expires_at 列（PRAGMA table_info）"
    );
    let idx: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'idx_memories_ttl'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(idx, 1, "自愈补回 idx_memories_ttl 部分索引");
    drop(conn);
    // 既有行仍在且字段值不丢；TTL 位随列去、补列恒 NULL = 回永续
    let got = s2.get_memory(&ttl_id).unwrap().unwrap();
    assert_eq!(
        got.body, "自愈前的 TTL 记忆",
        "自愈不丢既有行（字段值不丢）"
    );
    assert_eq!(got.expires_at, None, "TTL 位随列去、补列恒 NULL = 回永续");
    // 自愈后新写 TTL 记忆照常：归一落库 + exclude 面语义完整
    let mut fresh = nm("自愈后的新 TTL 记忆");
    fresh.expires_at = Some(crate::backend::normalize_expires_at("2099-06-01T00:00:00Z").unwrap());
    let fr = s2.add_memory(&fresh).unwrap();
    assert_eq!(
        fr.expires_at.as_deref(),
        Some("2099-06-01T00:00:00.000000000Z"),
        "自愈后新写 TTL 归一照常"
    );
    let mut gone = nm("自愈后的已过期记忆");
    gone.expires_at = Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
    let g = s2.add_memory(&gone).unwrap();
    let vis = s2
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
        .unwrap();
    let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
    assert!(
        ids.contains(&forever_id.as_str()) && ids.contains(&ttl_id.as_str()),
        "既有行 exclude 面照常可见（补列 NULL = 永续）"
    );
    assert!(ids.contains(&fr.id.as_str()), "新 TTL 行照常可见");
    assert!(!ids.contains(&g.id.as_str()), "新过期行 exclude 面隐身");
}

/// 满版本库索引在场断言——idx_memories_ttl
/// 从基线 DDL 挪入 migrate_v21 后：新建库（`user_version=0` 全链跑，
/// v21 步建索引）与满版本库重开（自愈探针只看列、不重放索引——已记
/// 账库 open 不再重放该 CREATE，幂等损失无碍）都保有该部分索引。
/// 锁「索引由迁移/新建路径保证存在」的库级不变量。
#[tokio::test]
async fn memories_ttl_index_present_fresh_and_full_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lingtai.db");
    let idx_count = |s: &SqliteStore| -> i64 {
        let conn = s.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'idx_memories_ttl'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let s = SqliteStore::open_with_dims(&path, 2).unwrap();
    assert_eq!(idx_count(&s), 1, "新建库（迁移链 v21 步）建部分索引");
    drop(s);
    let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
    assert_eq!(idx_count(&s2), 1, "满版本库重开索引仍在场（零漂移）");
}

/// v24 迁移：memories 加 trigger_at/fired_at 两列
/// （prospective 到期触发——与 expires_at TTL 镜像语义：到点浮现 vs
/// 到点消失）+ 部分索引 idx_memories_due（只索引挂账未触发行）。
/// 旧行两字段 NULL（零回填零漂移）；幂等守卫。
#[test]
fn migrate_v24_adds_prospective_columns() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
    // 先落一行「旧形态」记忆——列在场性 + 旧行零回填同验
    store.add_memory(&nm("v24 迁移断言前的旧行")).unwrap();
    let conn = store.inner.conn.lock().unwrap();
    // 两列在场且旧行 NULL
    let (t, f): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT trigger_at, fired_at FROM memories LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((t, f), (None, None), "旧行两字段 NULL（零回填）");
    // 部分索引在场（trigger_at 非空且未触发行才进索引）
    let idx: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' \
             AND name='idx_memories_due'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(idx, 1, "部分索引 idx_memories_due 必须在场");
}

/// v28 结构自愈——`occurred_at` 列被 DROP（DBA 残态，版本账不动）→ 重开
/// 补列；既有行保留且新列恒 NULL（行数据不动）；补列后读写照常。
#[test]
fn occurred_at_self_heal_readds_dropped_column() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lingtai.db");
    let id = {
        let s = SqliteStore::open_with_dims(&path, 2).unwrap();
        let m = s.add_memory(&nm("自愈前写入的记忆正文")).unwrap();
        let conn = s.inner.conn.lock().unwrap();
        conn.execute("ALTER TABLE memories DROP COLUMN occurred_at", [])
            .unwrap();
        m.id
    };
    let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
    {
        let conn = s2.inner.conn.lock().unwrap();
        let has: i64 = conn
            .query_row(
                "SELECT count(*) FROM pragma_table_info('memories') WHERE name = 'occurred_at'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has, 1, "自愈补回 occurred_at 列");
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, SQLITE_SCHEMA_VERSION, "自愈不拨版本账");
        let occ: Option<String> = conn
            .query_row(
                "SELECT occurred_at FROM memories WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(occ, None, "补列恒 NULL：旧行不被回填");
    }
    let m = s2.add_memory(&nm("自愈后新写入的记忆正文")).unwrap();
    assert_eq!(s2.get_memory(&m.id).unwrap().unwrap().body, m.body);
}

/// v22 结构自愈——`user_version=22` 已记账但 untrusted 列被
/// DROP / conflicts 表被 DROP（DBA 残态）→ 重开自愈重放 v22 补齐
/// （版本账不动，行数据不动）。
#[tokio::test]
async fn untrusted_conflicts_self_heal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lingtai.db");
    {
        let s = SqliteStore::open_with_dims(&path, 2).unwrap();
        s.upsert_transcript_tristate(&nt("s-heal", "自愈前的会话"), None)
            .unwrap();
        let conn = s.inner.conn.lock().unwrap();
        conn.execute_batch(
            "ALTER TABLE transcripts DROP COLUMN untrusted;
             DROP TABLE conflicts;",
        )
        .unwrap();
        // user_version 保持链尾（已记账残态——自愈面，非迁移面）
    }
    let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
    let conn = s2.inner.conn.lock().unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, SQLITE_SCHEMA_VERSION, "自愈不动版本账");
    assert!(
        column_exists(&conn, "transcripts", "untrusted").unwrap(),
        "自愈补回 untrusted 列"
    );
    assert!(
        table_exists(&conn, "conflicts").unwrap(),
        "自愈补回 conflicts 表"
    );
    let (flag,): (i64,) = conn
        .query_row("SELECT untrusted FROM transcripts", [], |r| {
            Ok((r.get(0)?,))
        })
        .unwrap();
    assert_eq!(flag, 0, "自愈不触行数据");
}

/// untrusted 行的隔离与读面——encode 门排除
/// （unprocessed_transcripts 不回 untrusted 行）、单条/列表/溯源读面
/// 照常、列表投影回 untrusted 位。
#[tokio::test]
async fn untrusted_gate_and_read_faces() {
    let s = tmp_store();
    let mut ext = nt("s-ext", "粘贴的外部网文长文");
    ext.untrusted = true;
    let ok = nt("s-ok", "正常会话");
    let t_ext = s.upsert_transcript_tristate(&ext, None).unwrap().record;
    let t_ok = s.upsert_transcript_tristate(&ok, None).unwrap().record;
    // encode 门：untrusted 行不进扫描窗
    let un = s.unprocessed_transcripts(None, 10, false).unwrap();
    assert_eq!(
        un.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec![t_ok.id.as_str()],
        "门只回可信行"
    );
    // 读面照常：单条 / 最新行 / upsert 回显位
    assert!(s.get_transcript(&t_ext.id).unwrap().unwrap().untrusted);
    assert!(
        s.latest_transcript_for("default", "mac1", "s-ext")
            .unwrap()
            .unwrap()
            .untrusted
    );
    assert!(!s.get_transcript(&t_ok.id).unwrap().unwrap().untrusted);
    // 列表投影回 untrusted 位（additive 键）
    let list = s
        .list_transcripts(&TranscriptFilter::default(), 10, 0)
        .unwrap();
    let by_id = |id: &str| list.iter().find(|r| r.id == id).unwrap();
    assert!(by_id(&t_ext.id).untrusted, "列表回 true 位");
    assert!(!by_id(&t_ok.id).untrusted, "可信行 false 位");
}

/// 批量回写命中时间——只动传入 id、空切片空转、未知 id 静默。
/// 经 list_memories 读回（不经 get，避免其自带单条刷新污染观察）。
#[test]
fn touch_accessed_sets_only_requested_ids() {
    let s = tmp_store();
    let m1 = s.add_memory(&nm("回写甲")).unwrap();
    let m2 = s.add_memory(&nm("回写乙")).unwrap();
    let m3 = s.add_memory(&nm("不回写丙")).unwrap();

    // 空切片 → Ok 空转（IN () 空列表不得构造非法 SQL）
    s.touch_accessed(&[]).unwrap();
    let mems = s
        .list_memories(None, None, None, None, None, 10, 0)
        .unwrap();
    assert!(mems.iter().all(|m| m.last_accessed_at.is_none()));

    // 命中两条（含一条未知 id）：仅 m1/m2 落 last_accessed_at，未知 id 静默
    s.touch_accessed(&[m1.id.clone(), "01NOPE".into(), m2.id.clone()])
        .unwrap();
    let mems = s
        .list_memories(None, None, None, None, None, 10, 0)
        .unwrap();
    let accessed_of = |id: &str| {
        mems.iter()
            .find(|m| m.id == id)
            .unwrap()
            .last_accessed_at
            .clone()
    };
    let (t1, t2) = (accessed_of(&m1.id), accessed_of(&m2.id));
    assert!(t1.is_some() && t2.is_some(), "传入 id 应回写");
    assert!(accessed_of(&m3.id).is_none(), "未传入 id 不得回写");
    // RFC3339 可解析（与 get 的单条刷新同形）
    assert!(chrono::DateTime::parse_from_rfc3339(&t1.unwrap()).is_ok());
    assert!(chrono::DateTime::parse_from_rfc3339(&t2.unwrap()).is_ok());
}

#[test]
fn update_writes_version_snapshot() {
    let s = tmp_store();
    let m = s.add_memory(&nm("v1")).unwrap();
    let mut upd = nm("v2");
    upd.body = "v2".into();
    let m2 = s
        .update_memory(&m.id, &upd, "human:hjx", "修正措辞")
        .unwrap();
    assert_eq!(m2.body, "v2");
    let n: i64 = {
        let c = s.inner.conn.lock().unwrap();
        c.query_row(
            "SELECT count(*) FROM memory_versions WHERE memory_id=?1",
            [&m.id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(n, 1);
}

#[test]
fn transcript_upsert_and_get() {
    let s = tmp_store();
    let t = s
        .upsert_transcript_tristate(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: "s1".into(),
                agent: "claude-code".into(),
                content: "[{\"role\":\"user\"}]".into(),
                untrusted: false,
            },
            None,
        )
        .unwrap()
        .record;
    assert_eq!(t.id.len(), 26);
    let got = s.get_transcript(&t.id).unwrap().unwrap();
    assert_eq!(got.content, "[{\"role\":\"user\"}]");
}
