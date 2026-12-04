//! sqlite 方言单测（原 sqlite.rs 内嵌 mod tests 整块迁入；保 mod 包装为行字节恒等）。
#![allow(clippy::module_inception)]

use super::migrations::{column_exists, table_exists};
use super::*;

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试库宿主（T-C3 TMPDIR 泄漏修复）：`SqliteStore::open(NamedTempFile::new()
    /// .path())` 的内联临时值在语句末尾——连接还开着——就把主库文件 unlink，
    /// SQLite 关连接时收不回 `-wal`/`-shm` 边车，每跑一次测试就往 TMPDIR 漏
    /// 两个文件。改由宿主结构体持有目录：字段按声明序 drop，先关 Store 连接、
    /// 再由 TempDir 递归清掉库文件与边车（[`tmp_store_drop_leaves_no_residue`]）。
    struct TmpStore {
        store: SqliteStore,
        _dir: tempfile::TempDir,
    }

    impl std::ops::Deref for TmpStore {
        type Target = SqliteStore;
        fn deref(&self) -> &SqliteStore {
            &self.store
        }
    }

    fn tmp_store() -> TmpStore {
        let dir = tempfile::tempdir().unwrap();
        // dims=2：向量用例的最小维度（dims 在 open 固定）
        let store = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        TmpStore { store, _dir: dir }
    }

    fn nm(body: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("t".into()),
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Pending,
            tags: vec!["proj".into()],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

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
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
            .unwrap();
        let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
        assert!(!ids.contains(&e.id.as_str()), "过期行 exclude 面隐身");
        assert!(ids.contains(&l.id.as_str()) && ids.contains(&f.id.as_str()));
        // 列表：exclude_expired=false（dream/watch 全量面）→ 全可见（零漂移）
        let all = s
            .list_memories_ranged(None, None, None, None, None, None, None, false, 100, 0)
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
        fresh.expires_at =
            Some(crate::backend::normalize_expires_at("2099-06-01T00:00:00Z").unwrap());
        let fr = s2.add_memory(&fresh).unwrap();
        assert_eq!(
            fr.expires_at.as_deref(),
            Some("2099-06-01T00:00:00.000000000Z"),
            "自愈后新写 TTL 归一照常"
        );
        let mut gone = nm("自愈后的已过期记忆");
        gone.expires_at =
            Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
        let g = s2.add_memory(&gone).unwrap();
        let vis = s2
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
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

    // ---- transcripts 按 (machine, session_id) upsert + 迁移 v2 ----

    fn nt(session_id: &str, content: &str) -> NewTranscript {
        NewTranscript {
            owner: "default".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        }
    }

    /// 显式 owner 的转录夹具（nt 的 owner 参数化形态）。
    fn nt_owner(owner: &str, session_id: &str, content: &str) -> NewTranscript {
        NewTranscript {
            owner: owner.into(),
            ..nt(session_id, content)
        }
    }

    /// 直查 transcripts 行数（测试断言用）。
    fn transcript_count(s: &SqliteStore) -> i64 {
        let c = s.inner.conn.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM transcripts", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn upsert_same_session_keeps_single_latest_row() {
        let s = tmp_store();
        let t1 = s
            .upsert_transcript_tristate(&nt("s1", "第一次全量"), None)
            .unwrap()
            .record;
        let t2 = s
            .upsert_transcript_tristate(&nt("s1", "第二次全量"), None)
            .unwrap()
            .record;
        assert_eq!(t1.id.len(), 26);
        assert_eq!(t2.id.len(), 26);
        assert_ne!(t1.id, t2.id, "重传应生成新 ULID");
        assert_eq!(transcript_count(&s), 1, "同 (machine, session_id) 只留一行");
        let got = s.get_transcript(&t2.id).unwrap().unwrap();
        assert_eq!(got.content, "第二次全量");
        assert!(s.get_transcript(&t1.id).unwrap().is_none(), "旧行应被删除");
    }

    #[test]
    fn upsert_different_sessions_coexist() {
        let s = tmp_store();
        s.upsert_transcript_tristate(&nt("s1", "a"), None).unwrap();
        s.upsert_transcript_tristate(&nt("s2", "b"), None).unwrap();
        assert_eq!(transcript_count(&s), 2, "不同 session 各留一行");
    }

    // ---- owner 列（迁移 v10）+ owner 范围 upsert/latest ----

    /// upsert 键含 owner：同 (machine, session_id) 不同 owner 两行共存；
    /// 同 owner 重传 → 单行新 ULID（只替换本人行，他人行不动）。
    #[test]
    fn transcript_upsert_key_includes_owner() {
        let s = tmp_store();
        let a1 = s
            .upsert_transcript_tristate(&nt_owner("alice", "s-own", "alice 全量"), None)
            .unwrap()
            .record;
        let b1 = s
            .upsert_transcript_tristate(&nt_owner("bob", "s-own", "bob 全量"), None)
            .unwrap()
            .record;
        assert_eq!(
            transcript_count(&s),
            2,
            "同 (machine, session_id) 不同 owner 两行共存"
        );
        assert_eq!(a1.owner, "alice", "落库记录携带 owner");
        assert_eq!(b1.owner, "bob");

        // 同 owner 重传 → 单行新 id；他人行不受波及
        let a2 = s
            .upsert_transcript_tristate(&nt_owner("alice", "s-own", "alice 全量 v2"), None)
            .unwrap()
            .record;
        assert_eq!(transcript_count(&s), 2, "同 owner 重传只替换本人行");
        assert_ne!(a1.id, a2.id, "重传应生成新 ULID");
        assert!(
            s.get_transcript(&a1.id).unwrap().is_none(),
            "alice 旧行被删"
        );
        assert!(
            s.get_transcript(&b1.id).unwrap().is_some(),
            "bob 行不受 alice 重传影响"
        );
    }

    /// v10 结构自愈的索引单缺失面：
    /// `user_version=10` 已记账、owner 列在场但 v10 两索引被 DROP →
    /// 重开自愈补齐两索引；版本不重拨、数据不动、owner 范围 DAO 照常。
    #[test]
    fn v10_self_heal_recreates_dropped_owner_indexes() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            s.upsert_transcript_tristate(&nt("s-heal", "自愈前的存量"), None)
                .unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch(
                "DROP INDEX idx_transcripts_owner_machine_session;
                 DROP INDEX idx_transcripts_owner_at;",
            )
            .unwrap();
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：版本账已记 v10");
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            for idx in [
                "idx_transcripts_owner_machine_session",
                "idx_transcripts_owner_at",
            ] {
                let n: i64 = c
                    .query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type='index' AND name = ?1",
                        params![idx],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(n, 1, "自愈应重建 {idx}");
            }
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 数据不动 + owner 范围 DAO 照常
        let got = s2
            .latest_transcript_for("default", "mac1", "s-heal")
            .unwrap()
            .unwrap();
        assert_eq!(got.content, "自愈前的存量");
    }

    // ---- memory_edges（DAO 行为双后端等价由 pg.rs
    // dual_tests 参数化锁定；此处覆盖 sqlite 专属面：级联零残留 + 自愈） ----

    /// ⑦ 迁移自愈：`user_version=11` 已记账但 memory_edges 被 DROP →
    /// 重开补建（表 + idx_edges_dst 同批）；版本不重拨；补建后 DAO 可写
    /// （空表重建，既有边不恢复——教义同 scope_acl/gen_cache 先例）。
    #[test]
    fn v11_self_heal_recreates_dropped_edges_table() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let v: i64 = {
                let c = s.inner.conn.lock().unwrap();
                c.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .unwrap()
            };
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：新库直开即 v11");
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE memory_edges;").unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name IN \
                     ('memory_edges', 'idx_edges_dst')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 2, "自愈应补建表与索引");
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 补建后 DAO 可写可读（空表形态，canonical 序锚定）
        let x = s2.add_memory(&nm("自愈后锚甲")).unwrap();
        let y = s2.add_memory(&nm("自愈后锚乙")).unwrap();
        s2.replace_edges(&x.id, &[new_edge(&y.id, 0.5)]).unwrap();
        let got = s2.edges_for(std::slice::from_ref(&x.id), 1).unwrap();
        assert_eq!(got.len(), 1);
        let (cs, cd) = canonical_edge(&x.id, &y.id);
        assert_eq!(
            (got[0].src_id.as_str(), got[0].dst_id.as_str()),
            (cs.as_str(), cd.as_str())
        );
    }

    /// 迁移自愈：`user_version=14` 已记账但实体两表被 DROP →
    /// 重开单事务补建（两表 + idx_entity_relations_dst 同批）；版本不
    /// 重拨；补建后 DAO 可写（空表重建，既有实体/关系不恢复——教义同
    /// memory_edges：表是结构，抽取产物可重扫重建）。
    #[test]
    fn v14_self_heal_recreates_dropped_entity_tables() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let v: i64 = {
                let c = s.inner.conn.lock().unwrap();
                c.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .unwrap()
            };
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：新库直开即 v14");
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE entity_relations; DROP TABLE entities;")
                .unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name IN \
                     ('entities', 'entity_relations', 'idx_entity_relations_dst')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 3, "自愈应补建两表与索引");
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 补建后 DAO 可写可读（空表形态：实体幂等 + 关系 + 邻接读回）
        let m = s2.add_memory(&nm("自愈后实体源")).unwrap();
        let e = s2.upsert_entity("Healed", "personal:hjx", None).unwrap();
        let e2 = s2.upsert_entity("Entity", "personal:hjx", None).unwrap();
        s2.insert_relation(&e, &e2, "测试", &m.id, "personal:hjx")
            .unwrap();
        let got = s2
            .relations_from_entities("personal:hjx", std::slice::from_ref(&e), 1)
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].src_id.as_str(), got[0].dst_id.as_str()),
            (e.as_str(), e2.as_str())
        );
    }

    /// 测试夹具：单条新边（reason 缺省规则降级口径）。
    fn new_edge(dst: &str, weight: f64) -> NewEdge {
        NewEdge {
            dst_id: dst.to_string(),
            weight,
            reason: "rule:knn".to_string(),
        }
    }

    /// 测试夹具：memory_edges 行数直查。
    fn _edges_count(s: &SqliteStore) -> i64 {
        let c = s.inner.conn.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM memory_edges", [], |r| r.get(0))
            .unwrap()
    }

    /// latest_transcript_for 的 owner 范围：两 owner 同 machine+session 各
    /// 一行 → 按 owner 取对；他人查无 → None。
    #[test]
    fn latest_transcript_for_owner_scoped() {
        let s = tmp_store();
        s.upsert_transcript_tristate(&nt_owner("alice", "s-os", "alice 最新"), None)
            .unwrap();
        s.upsert_transcript_tristate(&nt_owner("bob", "s-os", "bob 最新"), None)
            .unwrap();
        let a = s
            .latest_transcript_for("alice", "mac1", "s-os")
            .unwrap()
            .unwrap();
        assert_eq!(a.owner, "alice");
        assert_eq!(a.content, "alice 最新");
        let b = s
            .latest_transcript_for("bob", "mac1", "s-os")
            .unwrap()
            .unwrap();
        assert_eq!(b.owner, "bob");
        assert_eq!(b.content, "bob 最新");
        assert!(
            s.latest_transcript_for("carol", "mac1", "s-os")
                .unwrap()
                .is_none(),
            "他人（无行 owner）查无 → None"
        );
    }

    // ---- 替换三态判定 ----

    /// 首次上传 replaced=None；同内容 Unchanged（旧行原样返回）；恰含
    /// 前缀 Growth；差一字节/收缩 Rewrite；同 session 不同 machine 不构成
    /// 替换。旧行的 at/content 与库中被删行一致（判定输入是真实旧行）。
    #[test]
    fn upsert_transcript_tristate_classifies_replace() {
        let s = tmp_store();
        // 首次上传：无旧行
        let first = s
            .upsert_transcript_tristate(&nt("s1", "内容甲"), None)
            .unwrap();
        assert!(first.replaced.is_none(), "首次上传 replaced = None");
        assert_eq!(first.record.id.len(), 26);

        // 同内容重报 → Unchanged；返回的旧记录 = 被替换行本体
        let same = s
            .upsert_transcript_tristate(&nt("s1", "内容甲"), None)
            .unwrap();
        let (old, kind) = same.replaced.expect("同会话重报必有旧行");
        assert_eq!(kind, ReplaceKind::Unchanged);
        assert_eq!(old.id, first.record.id, "旧记录 id = 被删行");
        assert_eq!(old.content, "内容甲");
        assert_eq!(old.at, first.record.at, "旧记录 at = 被删行落库时刻");
        assert_eq!(old.machine, "mac1");

        // 恰含前缀（续写）→ Growth
        let grown = s
            .upsert_transcript_tristate(&nt("s1", "内容甲+续写"), None)
            .unwrap();
        assert_eq!(
            grown.replaced.as_ref().unwrap().1,
            ReplaceKind::Growth,
            "new.starts_with(old) = Growth"
        );

        // 差一字节（末位改写，非追加）→ Rewrite
        let rewritten = s
            .upsert_transcript_tristate(&nt("s1", "内容甲+续些"), None)
            .unwrap();
        assert_eq!(
            rewritten.replaced.as_ref().unwrap().1,
            ReplaceKind::Rewrite,
            "末位差一字节 = Rewrite（非前缀）"
        );

        // 收缩（回退）→ Rewrite（old 不再是 new 的前缀）
        let shrunk = s
            .upsert_transcript_tristate(&nt("s1", "内容"), None)
            .unwrap();
        assert_eq!(shrunk.replaced.as_ref().unwrap().1, ReplaceKind::Rewrite);

        // 同 session 不同 machine：另一行存在，不构成替换
        let other = s
            .upsert_transcript_tristate(
                &NewTranscript {
                    owner: "default".into(),
                    machine: "mac2".into(),
                    project: "p".into(),
                    session_id: "s1".into(),
                    agent: "claude-code".into(),
                    content: "另一机器同会话".into(),
                    untrusted: false,
                },
                None,
            )
            .unwrap();
        assert!(other.replaced.is_none(), "(machine, session_id) 联合判重");

        // 三态路径后库内仍只留最新一行
        let latest = s
            .upsert_transcript_tristate(&nt("s1", "终态"), None)
            .unwrap();
        assert_eq!(transcript_count(&s), 2, "mac1/s1 与 mac2/s1 各一行");
        let got = s.get_transcript(&latest.record.id).unwrap().unwrap();
        assert_eq!(got.content, "终态");
    }

    /// 按 (owner, machine,
    /// session_id) 取该会话最新行：owner 范围唯一索引保证至多一行——
    /// 重捕获替换（DELETE+INSERT）后即最新行；查无会话 → None。audit
    /// 哈希门控对照（`latest_transcript_for` + content 哈希比对）的 DAO 底座。
    #[test]
    fn latest_transcript_for_returns_replaced_latest_row() {
        let s = tmp_store();
        assert!(
            s.latest_transcript_for("default", "mac1", "s1")
                .unwrap()
                .is_none(),
            "空库查无会话 → None"
        );

        let first = s
            .upsert_transcript_tristate(&nt("s1", "第一次全量"), None)
            .unwrap()
            .record;
        let got = s
            .latest_transcript_for("default", "mac1", "s1")
            .unwrap()
            .unwrap();
        assert_eq!(got.id, first.id);
        assert_eq!(got.content, "第一次全量");
        assert_eq!(got.session_id, "s1");

        // 重捕获（整体替换）→ 返回的就是最新行（旧 id 已删）
        let second = s
            .upsert_transcript_tristate(&nt("s1", "第二次全量"), None)
            .unwrap()
            .record;
        let got = s
            .latest_transcript_for("default", "mac1", "s1")
            .unwrap()
            .unwrap();
        assert_eq!(got.id, second.id);
        assert_eq!(got.content, "第二次全量");

        // 同 session 不同 machine：联合键互不干扰
        s.upsert_transcript_tristate(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac2".into(),
                project: "p".into(),
                session_id: "s1".into(),
                agent: "claude-code".into(),
                content: "另一机器同会话".into(),
                untrusted: false,
            },
            None,
        )
        .unwrap();
        assert_eq!(
            s.latest_transcript_for("default", "mac1", "s1")
                .unwrap()
                .unwrap()
                .content,
            "第二次全量"
        );
        assert_eq!(
            s.latest_transcript_for("default", "mac2", "s1")
                .unwrap()
                .unwrap()
                .content,
            "另一机器同会话"
        );
        assert!(
            s.latest_transcript_for("default", "mac1", "sX")
                .unwrap()
                .is_none()
        );
    }

    // ---- list_transcripts——过滤栈 + q 子串 + 时间窗 + 分页 + 摘要投影 ----

    /// 全参转录夹具（过滤矩阵用——owner/machine/project/session_id
    /// 全可控；nt 固定 default/mac1/p 三段不够用）。
    fn nt_full(
        owner: &str,
        machine: &str,
        project: &str,
        session_id: &str,
        content: &str,
    ) -> NewTranscript {
        NewTranscript {
            owner: owner.into(),
            machine: machine.into(),
            project: project.into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        }
    }

    /// list_transcripts 全断言组：① 过滤矩阵（等值×4 单独
    /// 与组合）；② q 子串（命中/不命中、ASCII 大小写不敏感、`%`/`_`/`\`
    /// 转义三态按字面）；③ 时间窗闭区间两界；④ 排序 at DESC + 同 at
    /// id ASC；⑤ 分页翻页完整性；⑦ 空集。与 PG dual_tests 的同名用例
    /// 逐断言等价。
    #[test]
    fn list_transcripts_filter_query_range_order_paging() {
        let s = tmp_store();
        // at 全部显式（时间可控）；r2/r3 同 at 锁并列 id ASC 确定性
        let up =
            |t: &NewTranscript, at: &str| s.upsert_transcript_tristate(t, Some(at)).unwrap().record;
        let r1 = up(
            &nt_full("default", "m1", "pA", "s1", "讨论 ABC 方案"),
            "2026-03-01T10:00:00Z",
        );
        let r2 = up(
            &nt_full("default", "m2", "pA", "s2", "进度 100% 完成"),
            "2026-03-02T10:00:00Z",
        );
        let r3 = up(
            &nt_full("default", "m1", "pB", "s3", "a_c 字面下划线"),
            "2026-03-02T10:00:00Z",
        );
        let r4 = up(
            &nt_full("bob", "m1", "pA", "s4", "bob 的私会话"),
            "2026-03-03T10:00:00Z",
        );
        let r5 = up(
            &nt_full("default", "m2", "pD", "s5", "纯度 100x 度量"),
            "2026-03-04T10:00:00Z",
        );
        let r6 = up(
            &nt_full("default", "m2", "pC", "s6", "abc 字面无下划线"),
            "2026-03-05T10:00:00Z",
        );
        let r7 = up(
            &nt_full("default", "m2", "pC", "s7", "路径 C:\\dir 文件"),
            "2026-03-06T10:00:00Z",
        );
        let r8 = up(
            &nt_full("default", "m2", "pC", "s8", "路径 C:dir 无反斜杠"),
            "2026-03-07T10:00:00Z",
        );

        fn ids(rows: &[TranscriptSummary]) -> Vec<&str> {
            rows.iter().map(|r| r.id.as_str()).collect()
        }
        let call = |f: &TranscriptFilter| s.list_transcripts(f, 50, 0).unwrap();
        let base = || TranscriptFilter::default();
        let flt = |owner: Option<&str>,
                   machine: Option<&str>,
                   session: Option<&str>,
                   project: Option<&str>,
                   query: Option<&str>| TranscriptFilter {
            owner: owner.map(Into::into),
            machine: machine.map(Into::into),
            session_id: session.map(Into::into),
            project: project.map(Into::into),
            query: query.map(Into::into),
            range: None,
            include_purged: false,
        };

        // ⑦ 空集：无命中 owner → 空 vec
        assert!(
            call(&flt(Some("nobody"), None, None, None, None)).is_empty(),
            "无命中过滤 → 空集"
        );

        // ④ 排序：at DESC；r2/r3 同 at → id ASC（并列确定性，ULID 生成
        // 序不保证字典序，期望序按实际 id 排序算出）
        let mut tie = [r2.id.clone(), r3.id.clone()];
        tie.sort();
        let full = call(&base());
        assert_eq!(
            ids(&full),
            vec![
                r8.id.as_str(),
                r7.id.as_str(),
                r6.id.as_str(),
                r5.id.as_str(),
                r4.id.as_str(),
                tie[0].as_str(),
                tie[1].as_str(),
                r1.id.as_str(),
            ],
            "全量 = at DESC，同 at 并列按 id ASC"
        );

        // ① 过滤矩阵：等值×4 单独与组合命中
        assert_eq!(
            ids(&call(&flt(Some("bob"), None, None, None, None))),
            vec![r4.id.as_str()],
            "owner 过滤"
        );
        assert_eq!(
            ids(&call(&flt(None, Some("m1"), None, None, None))),
            vec![r4.id.as_str(), r3.id.as_str(), r1.id.as_str()],
            "machine 过滤"
        );
        assert_eq!(
            ids(&call(&flt(None, None, Some("s2"), None, None))),
            vec![r2.id.as_str()],
            "session_id 过滤"
        );
        assert_eq!(
            ids(&call(&flt(None, None, None, Some("pB"), None))),
            vec![r3.id.as_str()],
            "project 过滤"
        );
        assert_eq!(
            ids(&call(&flt(Some("default"), Some("m1"), None, None, None))),
            vec![r3.id.as_str(), r1.id.as_str()],
            "owner+machine 组合"
        );

        // ② q 子串：命中 / 不命中 / ASCII 大小写不敏感（双向）
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("ABC")))),
            vec![r6.id.as_str(), r1.id.as_str()],
            "q=ABC 命中 content ABC（r1）与 abc（r6）——大小写不敏感（at DESC 序）"
        );
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("abc")))),
            vec![r6.id.as_str(), r1.id.as_str()],
            "q=abc 同上（反向：小写查大写）"
        );
        assert!(
            call(&flt(None, None, None, None, Some("xyz"))).is_empty(),
            "q 不命中 → 空集"
        );

        // ② 转义三态：`%` 按字面（q "100%" 只命中字面 "100%"，不当通配
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("100%")))),
            vec![r2.id.as_str()],
            "q=100% 命中字面 100%（r5 的 100x 不命中——% 非通配）"
        );
        // ② `_` 按字面（q "a_c" 只匹配字面 a_c，不匹配 abc）
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("a_c")))),
            vec![r3.id.as_str()],
            "q=a_c 只命中字面 a_c（r6 的 abc 不命中——_ 非单字符通配）"
        );
        // ② `\` 按字面（q 含反斜杠命中字面 C:\dir；未被吞成转义符）
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("C:\\dir")))),
            vec![r7.id.as_str()],
            "q=C:\\dir 命中字面反斜杠（r8 的 C:dir 不命中）"
        );

        // ③ 时间窗闭区间：at == since / at == until 均命中
        let win = TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), Some("2026-03-03T10:00:00Z"))
            .unwrap()
            .unwrap();
        let rows = call(&TranscriptFilter {
            range: Some(win),
            include_purged: false,
            ..base()
        });
        assert_eq!(
            ids(&rows),
            vec![r4.id.as_str(), tie[0].as_str(), tie[1].as_str(),],
            "闭区间：r2/r3（at == since）与 r4（at == until）均命中"
        );
        let since_only = TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            ids(&call(&TranscriptFilter {
                range: Some(since_only),
                include_purged: false,
                ..base()
            }))
            .len(),
            7,
            "仅下界：r1（at < since）排除，含 == since 的 r2/r3"
        );
        let until_only = TimeRange::parse_opt(None, Some("2026-03-01T10:00:00Z"))
            .unwrap()
            .unwrap();
        assert_eq!(
            ids(&call(&TranscriptFilter {
                range: Some(until_only),
                include_purged: false,
                ..base()
            })),
            vec![r1.id.as_str()],
            "仅上界：只留 at <= until（r1 == until 命中）"
        );

        // ⑤ 分页：pC 三行（r8/r7/r6）limit 2 offset 0/2 翻页完整
        let page1 = call(&flt(None, None, None, Some("pC"), None));
        assert_eq!(page1.len(), 3, "pC 共三行");
        let p1 = s
            .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 0)
            .unwrap();
        let p2 = s
            .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 2)
            .unwrap();
        assert_eq!(ids(&p1), &ids(&page1)[..2], "第一页 = 前两行");
        assert_eq!(ids(&p2), &ids(&page1)[2..], "第二页 = 余下一行");
        assert_eq!(p1.len() + p2.len(), 3, "翻页并集完整无重叠");
    }

    /// 摘要投影：content 不出库——excerpt = 前 200 字符、
    /// content_len = 字符数（中文按字符非字节）；短内容原样。
    #[test]
    fn list_transcripts_summary_projection() {
        let s = tmp_store();
        let long_en = "x".repeat(300);
        let long_zh = "汉".repeat(300);
        let up = |session: &str, content: &str, at: &str| {
            s.upsert_transcript_tristate(&nt_full("default", "m1", "p", session, content), Some(at))
                .unwrap()
        };
        up("s-en", &long_en, "2026-03-01T00:00:00Z");
        up("s-zh", &long_zh, "2026-03-02T00:00:00Z");
        up("s-short", "短内容", "2026-03-03T00:00:00Z");

        let rows = s
            .list_transcripts(&TranscriptFilter::default(), 10, 0)
            .unwrap();
        assert_eq!(rows.len(), 3);
        let by = |session: &str| {
            rows.iter()
                .find(|r| r.session_id == session)
                .unwrap_or_else(|| panic!("缺 {session} 行"))
        };
        let en = by("s-en");
        assert_eq!(en.excerpt, "x".repeat(200), "ASCII excerpt = 前 200 字符");
        assert_eq!(en.excerpt.len(), 200);
        assert_eq!(en.content_len, 300, "content_len = 字符数");
        let zh = by("s-zh");
        assert_eq!(zh.excerpt, "汉".repeat(200), "中文 excerpt = 前 200 字符");
        assert_eq!(zh.excerpt.chars().count(), 200, "中文按字符非字节");
        assert_eq!(zh.content_len, 300, "300 个汉字 content_len == 300");
        let short = by("s-short");
        assert_eq!(short.excerpt, "短内容", "短内容 excerpt 原样");
        assert_eq!(short.content_len, 3, "短内容 content_len = 字符数");
    }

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
            to_user: to.into(),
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
        // u1：active 两条（边端点）+ 子树 conflict（三段归首段
        // owner）——共 3 行；边两端 scope 须一致，子树行不
        // 作边端点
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
        s.replace_edges(&m1.id, &[new_edge(&m2.id, 0.5)]).unwrap();
        s.replace_edges(&m4.id, &[new_edge(&m5.id, 0.6)]).unwrap();
        s.replace_edges(&t1.id, &[new_edge(&t2.id, 0.7)]).unwrap();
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
                events_anonymized: 3,
                surviving_versions_anonymized: 1,
            },
            "counts 与实删数一致（events 3 = actor 改写 2 + payload 键改写 1）"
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
        assert!(
            s.edges_for(&[m1.id.clone(), m2.id.clone()], 1)
                .unwrap()
                .is_empty(),
            "触达 u1 记忆的边零残留"
        );
        assert_eq!(
            s.edges_for(&[m4.id.clone(), m5.id.clone()], 1)
                .unwrap()
                .len(),
            1,
            "他人间边保留"
        );
        assert_eq!(
            s.edges_for(&[t1.id.clone(), t2.id.clone()], 1)
                .unwrap()
                .len(),
            1,
            "team 边保留"
        );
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
                "events_anonymized": 3, "surviving_versions_anonymized": 1,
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
        let n = s.purge_expired_transcripts_ids(30, 100, now).unwrap().len();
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
            s.purge_expired_transcripts_ids(30, 100, now).unwrap().len(),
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
        assert_eq!(s.count_expired_transcripts(30, now).unwrap(), 0);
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
        assert_eq!(s.count_expired_transcripts(30, now).unwrap(), 2);
        // batch=1 分轮：两轮各清 1，第三轮 0（收敛）
        assert_eq!(
            s.purge_expired_transcripts_ids(30, 1, now).unwrap().len(),
            1
        );
        assert_eq!(
            s.purge_expired_transcripts_ids(30, 1, now).unwrap().len(),
            1
        );
        assert_eq!(
            s.purge_expired_transcripts_ids(30, 1, now).unwrap().len(),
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
        let ids = s.purge_expired_transcripts_ids(30, 100, now).unwrap();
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
            s.purge_expired_transcripts_ids(30, 100, now)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            s.purge_expired_transcripts_ids(30, 100, now).unwrap().len(),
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
            (all[0].from_user.as_str(), all[0].to_user.as_str()),
            ("u2", "u3")
        );
        assert_eq!(all[0].id, b.id, "幸存交接单 = 引用了被抹除父单的 b");
        assert_eq!(
            all[0].parent_handoff_id, None,
            "幸存交接单的父引用置空（悬空容忍家族），purge 不被 FK 卡死"
        );
        assert!(
            s.list_handoffs("u1", "all", &[]).unwrap().is_empty(),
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
    /// （pf:o:team:eng 等）及非 per-owner 族（decay_cursor 全局游标）
    /// 保留；幂等重跑零残留照旧。与 pg.rs harness 同族用例逐断言等价。
    #[test]
    fn purge_user_data_clears_gen_cache_and_dream_state_owner_keys() {
        let s = tmp_store();
        // 预置：u1 键族（gen_cache 两参数行 + dream_state 四族五行）+
        // 他人 u2 / 前缀边界 u11 / 团队 / 全局游标
        let seed_u1 = || {
            s.set_gen_cache("l0:o=u1:s=0:l=0", r#"{"summary":"u1 摘要"}"#, "fp-1")
                .unwrap();
            s.set_gen_cache("l0:o=u1:s=8:l=15", r#"{"summary":"u1 摘要二"}"#, "fp-2")
                .unwrap();
            s.set_dream_state("enc:o:u1", "42").unwrap();
            s.set_dream_state("enc:o:u1:t:mac-1:s-9", "hash-u1")
                .unwrap();
            s.set_dream_state("pf:o:u1", "2026-01-01T00:00:00Z")
                .unwrap();
            s.set_dream_state("lk:o:u1", "wm-u1").unwrap();
            s.set_dream_state("ent:o:u1", "wm-u1").unwrap();
        };
        seed_u1();
        s.set_gen_cache("l0:o=u11:s=0:l=0", r#"{"summary":"u11 摘要"}"#, "fp-3")
            .unwrap();
        s.set_gen_cache("l0:o=u2:s=0:l=0", r#"{"summary":"u2 摘要"}"#, "fp-4")
            .unwrap();
        s.set_dream_state("enc:o:u2", "7").unwrap();
        s.set_dream_state("pf:o:u2", "wm-u2").unwrap();
        s.set_dream_state("lk:o:u2", "wm-u2").unwrap();
        s.set_dream_state("ent:o:u2", "wm-u2").unwrap();
        s.set_dream_state("enc:o:u11", "9").unwrap();
        s.set_dream_state("pf:o:team:eng", "wm-team").unwrap();
        s.set_dream_state("lk:o:team:eng", "wm-team").unwrap();
        s.set_dream_state("ent:o:team:eng", "wm-team").unwrap();
        s.set_dream_state("decay_cursor", "01ABC").unwrap();

        let assert_residue = |stage: &str| {
            assert!(
                s.get_gen_cache("l0:o=u1:s=0:l=0").unwrap().is_none()
                    && s.get_gen_cache("l0:o=u1:s=8:l=15").unwrap().is_none(),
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
            assert!(s.get_gen_cache("l0:o=u2:s=0:l=0").unwrap().is_some());
            assert!(
                s.get_gen_cache("l0:o=u11:s=0:l=0").unwrap().is_some(),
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
                ("decay_cursor", "01ABC"),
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

    /// escape_like 单测：`%`/`_`/`\` 前加 `\`，其余（含中文）原样。
    #[test]
    fn escape_like_escapes_wildcards_and_backslash() {
        assert_eq!(escape_like("100%_x\\"), "100\\%\\_x\\\\");
        assert_eq!(escape_like("普通 abc"), "普通 abc");
        assert_eq!(escape_like(""), "");
    }

    /// 前缀查询返回完整行（含 status，按 id 升序）；
    /// 与既有 memories_by_source 同命中集；数组任一元素命中即整行入选。
    #[test]
    fn memories_by_source_prefix_returns_rows_with_status() {
        let s = tmp_store();
        let mut m1 = nm("新格式命中");
        m1.sources = vec![
            "other:src".into(),
            format!("lt:t:mac1:s-1:{}", "ab".repeat(8)),
        ];
        let m1 = s.add_memory(&m1).unwrap();
        let mut m2 = nm("旧格式精确命中");
        m2.sources = vec!["lt:t:mac1:2026-11-19:01jdexample0000000000000".into()];
        let m2 = s.add_memory(&m2).unwrap();
        let mut m3 = nm("无关来源");
        m3.sources = vec!["lt:t:mac2:s-1:deadbeefdeadbeef".into()];
        s.add_memory(&m3).unwrap();

        let rows = s
            .memories_by_source_prefix("lt:t:mac1:s-1:")
            .unwrap()
            .iter()
            .map(|m| m.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            vec![m1.id.clone()],
            "仅新格式前缀命中（含多元素数组）"
        );

        let rows = s
            .memories_by_source_prefix("lt:t:mac1:2026-11-19:01jdexample0000000000000")
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, m2.id);
        assert_eq!(rows[0].status, MemoryStatus::Pending, "返回整行含 status");
        assert_eq!(rows[0].body, "旧格式精确命中");

        // 与既有 id 口径同命中集（宽前缀下三行全中）
        let ids = s.memories_by_source_prefix("lt:t:").unwrap();
        assert_eq!(
            ids.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            s.memories_by_source("lt:t:").unwrap(),
            "前缀语义与 memories_by_source 一致"
        );
        assert_eq!(
            ids.len(),
            3,
            "lt:t: 宽前缀三行全中（machine 维度由查询键收窄）"
        );
    }

    // ---- dream_state kv（迁移 v3）+ 水位扫描 + sources 前缀判重 ----

    // ---- scope_acl（迁移 v6 + DAO + CHECK 约束） ----

    // ---- team_members + scope_meta(v15 迁移 + DAO + 自愈) ----

    /// v15 迁移 + team_members/scope_meta DAO 全链（trait 对象走 async 桥——
    /// acl_roundtrip_and_migration_v6 同区同族）：成员 UPSERT 覆盖 +
    /// team/user 升序确定性 + 删除幂等；档位 UPSERT 覆盖 + 删除（回缺省
    /// internal）；`user_version=15` 已记账但表被 DROP → 重开自愈补建
    /// **空表**（档位行不恢复、成员表不受牵连——表是结构，行是数据）。
    #[tokio::test]
    async fn v15_team_members_scope_meta_roundtrip_and_selfheal() {
        let dir = tempfile::tempdir().unwrap();
        let lt: std::sync::Arc<dyn StoreBackend> =
            Arc::new(SqliteStore::open(&dir.path().join("t.sqlite")).unwrap());
        // 成员 UPSERT 覆盖 + 全量升序 + 删除幂等
        lt.upsert_team_member("team:eng", "bob", Role::Writer)
            .await
            .unwrap();
        lt.upsert_team_member("team:eng", "bob", Role::Admin)
            .await
            .unwrap();
        lt.upsert_team_member("team:eng", "alice", Role::Reader)
            .await
            .unwrap();
        let rows = lt.list_team_members().await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].user, "alice");
        assert_eq!(rows[1].role, Role::Admin);
        assert_ne!(rows[1].created_at, rows[1].modified_at); // 首插定 vs 每写刷新
        lt.delete_team_member("team:eng", "ghost").await.unwrap(); // 幂等空转
        // 档位 UPSERT 覆盖 + 删除（回缺省）
        lt.upsert_scope_meta("team:eng", Visibility::Private, None)
            .await
            .unwrap();
        lt.upsert_scope_meta("team:eng", Visibility::Internal, None)
            .await
            .unwrap();
        assert_eq!(
            lt.list_scope_meta().await.unwrap()[0].visibility,
            Visibility::Internal
        );
        lt.delete_scope_meta("team:eng").await.unwrap();
        assert!(lt.list_scope_meta().await.unwrap().is_empty());
        // 自愈：DROP 后重开补建空表
        lt.upsert_scope_meta("project:x", Visibility::Private, None)
            .await
            .unwrap();
        drop(lt);
        let path = dir.path().join("t.sqlite");
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute("DROP TABLE scope_meta", []).unwrap();
        drop(raw);
        let lt2: std::sync::Arc<dyn StoreBackend> = Arc::new(SqliteStore::open(&path).unwrap());
        assert!(lt2.list_scope_meta().await.unwrap().is_empty());
        assert_eq!(lt2.list_team_members().await.unwrap().len(), 2);
    }

    #[test]
    fn two_seg_root_three_forms() {
        assert_eq!(crate::backend::two_seg_root("team:eng:lingtai"), "team:eng");
        assert_eq!(crate::backend::two_seg_root("project:x"), "project:x");
        assert_eq!(crate::backend::two_seg_root("team:eng"), "team:eng");
    }

    /// users 迁移 v8 + DAO 全链——open 建表；create/get/list（username
    /// 升序）；find_by_token_hash 的 **disabled_at IS NULL 过滤**（禁用即
    /// 凭证失效）；reset 换 hash 后旧 hash 未命中；disable/enable 往返；
    /// delete 级联清 scope_acl 同名行且 memories 不动；缺用户的
    /// UPDATE/DELETE → NotFound。跨后端等价断言见 pg.rs 参数化用例。
    #[test]
    fn users_migration_v8_and_dao_cycle() {
        let s = tmp_store();
        // 迁移建表 + 版本记账（user_version = SQLITE_SCHEMA_VERSION）
        {
            let conn = s.inner.conn.lock().unwrap();
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='users'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "open 应建 users 表（迁移 v8）");
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SQLITE_SCHEMA_VERSION);
        }
        assert!(s.list_users().unwrap().is_empty());

        // 建号：普通 + 超管
        s.create_user("alice", "hash-alice", false, None).unwrap();
        s.create_user("root", "hash-root", true, None).unwrap();

        // find_by_token_hash：命中 / 未命中
        let alice = s.find_user_by_token_hash("hash-alice").unwrap().unwrap();
        assert_eq!(alice.username, "alice");
        assert!(!alice.is_admin);
        assert!(alice.disabled_at.is_none());
        assert!(s.find_user_by_token_hash("hash-nope").unwrap().is_none());

        // list：username 升序确定性
        let users = s.list_users().unwrap();
        assert_eq!(
            users
                .iter()
                .map(|u| u.username.as_str())
                .collect::<Vec<_>>(),
            vec!["alice", "root"]
        );

        // 禁用：find 过滤（凭证失效），get 仍可见（管理面）
        s.set_user_disabled("alice", true).unwrap();
        assert!(
            s.find_user_by_token_hash("hash-alice").unwrap().is_none(),
            "禁用即认证失效（disabled_at IS NULL 过滤）"
        );
        let got = s.get_user("alice").unwrap().unwrap();
        assert!(got.disabled_at.is_some(), "get 可见禁用状态");
        // 启用往返：恢复认证
        s.set_user_disabled("alice", false).unwrap();
        assert!(s.find_user_by_token_hash("hash-alice").unwrap().is_some());
        assert!(
            s.get_user("alice").unwrap().unwrap().disabled_at.is_none(),
            "enable 置 NULL"
        );

        // reset：换 hash 后旧 hash 不再命中（旧 token 即失效——多 token
        // reset_user_token 吊销全部旧令牌 + 签发 label="reset" 新行）
        s.reset_user_token("alice", "hash-alice-2").unwrap();
        assert!(s.find_user_by_token_hash("hash-alice").unwrap().is_none());
        assert!(s.find_user_by_token_hash("hash-alice-2").unwrap().is_some());

        // 缺用户：UPDATE / DELETE 均 NotFound（CoreError → REST 404）
        for err in [
            s.reset_user_token("ghost", "h").unwrap_err(),
            s.set_user_disabled("ghost", true).unwrap_err(),
        ] {
            assert!(
                matches!(
                    err.downcast_ref::<lingtai_types::model::CoreError>(),
                    Some(lingtai_types::model::CoreError::NotFound(_))
                ),
                "缺用户应 NotFound：{err:#}"
            );
        }
        assert!(
            !s.delete_user_cascade_guard_last_admin("ghost").unwrap(),
            "缺行删除 false"
        );

        // 级联清理：scope_acl 同名 user 行随删，memories 软数据不动
        s.set_acl("team:eng", "alice", crate::backend::Role::Writer)
            .unwrap();
        s.set_acl("team:ops", "bob", crate::backend::Role::Reader)
            .unwrap();
        let m = s.add_memory(&nm("级联清理锚点")).unwrap();
        assert!(s.delete_user_cascade_guard_last_admin("alice").unwrap());
        let rest = s.list_acl().unwrap();
        assert!(
            !rest.iter().any(|r| r.user == "alice"),
            "alice 的 ACL 行被级联清理"
        );
        assert!(rest.iter().any(|r| r.user == "bob"), "他人 ACL 行不受扰");
        assert!(s.get_user("alice").unwrap().is_none(), "物理删（行不存在）");
        assert!(
            s.get_memory(&m.id).unwrap().is_some(),
            "memories 软数据不动"
        );

        // 唯一索引兜底：同 token_hash 二次入库被库级约束拒绝
        let dup = s.create_user("carol", "hash-root", false, None);
        assert!(dup.is_err(), "token_hash UNIQUE 应拒绝重复");
    }

    /// 锁死保护单语句化：锁死判定与 disable/delete 写入融进
    /// **同一条条件语句**（`... AND (NOT is_admin OR (SELECT count(*) FROM
    /// users WHERE is_admin) > 1)`，rows_affected 判定）——唯一超管行拒
    /// （false，无副作用）；第二超管在账即放行；非超管恒放行；guard 删除
    /// 的 scope_acl 级联清理照走；计数含已禁用的超管行（Task A 语义保持）。
    #[test]
    fn users_lock_guard_single_statement_semantics() {
        let s = tmp_store();
        // 目标缺行 → false（0 行；调用方以前置 get_user 区分 404 与锁死）
        assert!(!s.disable_user_guard_last_admin("root").unwrap());
        assert!(!s.delete_user_cascade_guard_last_admin("root").unwrap());

        s.create_user("root", "hash-root", true, None).unwrap();
        s.create_user("alice", "hash-alice", false, None).unwrap();
        s.set_acl("team:eng", "alice", crate::backend::Role::Writer)
            .unwrap();
        // 唯一超管行：disable / delete 均 false 且无副作用
        assert!(
            !s.disable_user_guard_last_admin("root").unwrap(),
            "唯一超管禁用被拒"
        );
        assert!(
            s.get_user("root").unwrap().unwrap().disabled_at.is_none(),
            "拒绝即无副作用"
        );
        assert!(
            !s.delete_user_cascade_guard_last_admin("root").unwrap(),
            "唯一超管删除被拒"
        );
        assert!(s.get_user("root").unwrap().is_some(), "行保留");

        // 非超管：恒放行（锁死只罩 is_admin 行）；重复禁仍 true（重落时间戳）
        assert!(s.disable_user_guard_last_admin("alice").unwrap());
        assert!(s.get_user("alice").unwrap().unwrap().disabled_at.is_some());
        assert!(s.disable_user_guard_last_admin("alice").unwrap());

        // 第二超管在账 → root 可禁；root 的 is_admin 行在账 → root2 可删；
        // 随后 root 成唯一（已禁用）超管行 → 仍锁（计数含禁用行）
        s.create_user("root2", "hash-root2", true, None).unwrap();
        assert!(
            s.disable_user_guard_last_admin("root").unwrap(),
            "第二超管在账，root 可禁"
        );
        assert!(
            s.delete_user_cascade_guard_last_admin("root2").unwrap(),
            "root 的 is_admin 行在账，root2 可删"
        );
        assert!(
            !s.disable_user_guard_last_admin("root").unwrap(),
            "唯一（已禁用）超管行仍锁"
        );
        assert!(
            !s.delete_user_cascade_guard_last_admin("root").unwrap(),
            "唯一（已禁用）超管行删仍拒"
        );

        // guard 删除的级联清理照走（alice 的 ACL 行随删——本测试唯一一行）
        assert!(s.delete_user_cascade_guard_last_admin("alice").unwrap());
        assert!(
            !s.list_acl().unwrap().iter().any(|r| r.user == "alice"),
            "同名 ACL 行级联清理"
        );
        assert!(s.get_user("alice").unwrap().is_none(), "物理删");
    }

    /// users 自愈——`user_version=8` 已记账但表被 DROP → 重开 info
    /// 日志 + 补建**空表**（账号不恢复——bootstrap 超管按需重建，
    /// 教义同 scope_acl）；DAO 随即可用；重开幂等。（v16 起令牌行外键
    /// 引用 users——误删场景实际是两表齐 DROP：先 user_tokens 后 users，
    /// FK 才放行 DELETE TABLE；两表齐缺时 v8 自愈重放 MIGRATE_V8〔带
    /// token_hash 列〕、v16 自愈随后把 users 重建回 v16 形态并补
    /// user_tokens——组合收敛正确。）
    #[test]
    fn open_self_heals_dropped_users() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            s.create_user("alice", "hash-alice", false, None).unwrap();
            assert_eq!(s.list_users().unwrap().len(), 1, "前置：行已落");
            drop(s);
        }
        {
            let c = Connection::open(&db).unwrap();
            // v16 起 user_tokens FK 引用 users：先删子表再删父表
            c.execute_batch("DROP TABLE user_tokens; DROP TABLE users;")
                .unwrap();
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：user_version 已记账（v8）");
        }
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert!(
            s2.list_users().unwrap().is_empty(),
            "自愈补建的是空表（账号不恢复）"
        );
        s2.create_user("bob", "hash-bob", false, None).unwrap();
        assert_eq!(s2.list_users().unwrap().len(), 1, "DAO 随即可用");
        drop(s2);
        let s3 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert_eq!(s3.list_users().unwrap().len(), 1, "重开幂等（行保留）");
        // v16 自愈组合收敛：users 重建回 v16 形态（无 token_hash 列）
        let conn = s3.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(users)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        drop(stmt);
        drop(conn);
        assert!(
            !cols.contains(&"token_hash".to_string()),
            "v8 重放后 v16 自愈把 users 收敛回 v16 形态"
        );
    }

    // ---- user_tokens 多 token DAO（v16）+ 迁移无感 ----

    /// issue/list/revoke 往返 + 多 token 并存——建号自带首枚
    /// （label "created"）后另签两枚（"a"/"b"）；list id 升序（= 签发序）
    /// 且 `TokenRecord` 无 hash 字段（编译期即锁——结构体没有的字段无从
    /// 外泄）；多枚各自认证命中同 username；吊销单枚另一枚照常（互不踢）；
    /// 重复吊销幂等 0；username 定域（跨用户吊不动他人行）；缺用户签发
    /// NotFound。
    #[test]
    fn user_tokens_issue_list_revoke_roundtrip() {
        let s = tmp_store();
        s.create_user("alice", "hash-created", false, None).unwrap();
        // 缺用户签发 → NotFound（REST 404 同口径）
        assert!(matches!(
            s.issue_token("ghost", "hash-x", "a", None)
                .unwrap_err()
                .downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ));
        let id1 = s.issue_token("alice", "hash-a", "a", None).unwrap();
        let id2 = s.issue_token("alice", "hash-b", "b", None).unwrap();
        assert!(id2 > id1, "自增 id（升序 = 签发序）");

        // list：id 升序；TokenRecord 无 hash 字段是编译期事实
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(
            toks.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(),
            vec!["created", "a", "b"],
            "建号首枚 + 两枚追加，id 升序"
        );
        assert!(toks.iter().all(|t| !t.created_at.is_empty()));

        // 多 token 并存：三枚各自认证命中同 username
        for h in ["hash-created", "hash-a", "hash-b"] {
            assert_eq!(
                s.find_user_by_token_hash(h).unwrap().unwrap().username,
                "alice",
                "多 token 并存认证各自命中（{h}）"
            );
        }
        assert!(s.find_user_by_token_hash("hash-nope").unwrap().is_none());

        // 吊销单枚：另一枚照常（互不踢）；重复吊销幂等 0
        assert_eq!(s.revoke_token("alice", id1).unwrap(), 1);
        assert!(s.find_user_by_token_hash("hash-a").unwrap().is_none());
        assert!(s.find_user_by_token_hash("hash-b").unwrap().is_some());
        assert_eq!(s.revoke_token("alice", id1).unwrap(), 0, "幂等空转");

        // username 定域：bob 名义吊不动 alice 的行
        s.create_user("bob", "hash-bob", false, None).unwrap();
        assert_eq!(s.revoke_token("bob", id2).unwrap(), 0, "跨用户吊销定向拒绝");
        assert!(s.find_user_by_token_hash("hash-b").unwrap().is_some());
    }

    /// reset = 核弹——建号 + 追加两枚后 reset → 旧令牌全失效、新
    /// hash 命中；list 只剩 1 条 label="reset"；缺用户 reset NotFound；
    /// token_hash UNIQUE 库级兜底。
    #[test]
    fn user_tokens_reset_and_revoke_all() {
        let s = tmp_store();
        s.create_user("alice", "hash-0", false, None).unwrap();
        s.issue_token("alice", "hash-1", "a", None).unwrap();
        s.issue_token("alice", "hash-2", "b", None).unwrap();
        assert_eq!(s.list_tokens("alice").unwrap().len(), 3);

        s.reset_user_token("alice", "hash-new").unwrap();
        for h in ["hash-0", "hash-1", "hash-2"] {
            assert!(
                s.find_user_by_token_hash(h).unwrap().is_none(),
                "旧 token（{h}）reset 后全失效"
            );
        }
        assert_eq!(
            s.find_user_by_token_hash("hash-new")
                .unwrap()
                .unwrap()
                .username,
            "alice",
            "新 hash 生效"
        );
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 1, "reset 后单行");
        assert_eq!(toks[0].label, "reset");

        // 缺用户 reset → NotFound（REST 404）
        assert!(matches!(
            s.reset_user_token("ghost", "h")
                .unwrap_err()
                .downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ));

        // UNIQUE 兜底：他人已占的 hash 二次签发被库级约束拒绝
        s.create_user("carol", "hash-carol", false, None).unwrap();
        assert!(
            s.issue_token("alice", "hash-carol", "dup", None).is_err(),
            "token_hash UNIQUE 应拒绝重复"
        );
    }

    /// set_user_admin 升降级（单语句条件判定）+ disable 全 token 齐
    /// 失效 + delete_user_cascade_guard_last_admin 级联清令牌行。唯一超管
    /// 降 false → Ok(false) 锁死；二号超管在账后降级放行；升级恒放行
    /// （认证查询即见 is_admin）；缺行 false（404 归调用方前置 get_user）。
    #[test]
    fn user_tokens_admin_disable_and_delete_cascade() {
        let s = tmp_store();
        s.create_user("alice", "hash-alice", false, None).unwrap();
        s.create_user("root", "hash-root", true, None).unwrap();

        // 唯一超管降级锁死：root 是唯一 is_admin 行
        assert!(
            !s.set_user_admin("root", false).unwrap(),
            "唯一超管降级被锁"
        );
        assert!(
            s.find_user_by_token_hash("hash-root")
                .unwrap()
                .unwrap()
                .is_admin,
            "拒绝即无副作用"
        );

        // 二号超管在账 → 降一号放行
        s.create_user("root2", "hash-root2", true, None).unwrap();
        assert!(
            s.set_user_admin("root", false).unwrap(),
            "二号在账，降 root 放行"
        );
        assert!(
            !s.find_user_by_token_hash("hash-root")
                .unwrap()
                .unwrap()
                .is_admin,
            "降级生效（认证查询即见）"
        );

        // 升级恒放行；缺行 false
        assert!(s.set_user_admin("alice", true).unwrap(), "升级恒放行");
        assert!(
            s.find_user_by_token_hash("hash-alice")
                .unwrap()
                .unwrap()
                .is_admin
        );
        assert!(
            !s.set_user_admin("ghost", true).unwrap(),
            "缺行 0 行（false）"
        );

        // disable：该用户全部 token 齐失效（认证 JOIN 过滤）；行保留
        s.issue_token("alice", "hash-a2", "a", None).unwrap();
        s.set_user_disabled("alice", true).unwrap();
        for h in ["hash-alice", "hash-a2"] {
            assert!(
                s.find_user_by_token_hash(h).unwrap().is_none(),
                "禁用即全部 token 失效（{h}）"
            );
        }
        assert_eq!(
            s.list_tokens("alice").unwrap().len(),
            2,
            "令牌行保留（失效在认证面）"
        );

        // delete_user_cascade_guard_last_admin：user_tokens 行随删
        assert!(s.delete_user_cascade_guard_last_admin("alice").unwrap());
        assert!(s.list_tokens("alice").unwrap().is_empty(), "级联清理令牌行");
        assert!(s.get_user("alice").unwrap().is_none());
    }

    /// user_tokens 自愈——`user_version=16` 已记账但表被 DROP → 重开
    /// info + 补建**空表**（令牌行不恢复——凭证数据自证不能，重发即恢复；
    /// users 行不动）；重放安全（users 已无 token_hash 列，守卫短路搬运）；
    /// DAO 随即可用。
    #[test]
    fn open_self_heals_dropped_user_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            s.create_user("alice", "hash-alice", false, None).unwrap();
            assert_eq!(s.list_tokens("alice").unwrap().len(), 1, "前置：令牌行已落");
            drop(s);
        }
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch("DROP TABLE user_tokens").unwrap();
        }
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert!(
            s2.list_tokens("alice").unwrap().is_empty(),
            "自愈补建空表（令牌行不恢复）"
        );
        assert_eq!(s2.list_users().unwrap().len(), 1, "users 行不受扰");
        assert!(
            s2.find_user_by_token_hash("hash-alice").unwrap().is_none(),
            "旧 hash 随令牌行丢失（重发即恢复）"
        );
        let id = s2.issue_token("alice", "hash-2", "a", None).unwrap();
        assert_eq!(s2.revoke_token("alice", id).unwrap(), 1, "DAO 随即可用");
    }

    // ---- user_tokens.expires_at TTL DAO（v17）----

    /// TTL 签发与认证过期过滤——未到期照常命中；已过期 → None（与
    /// 未知 token 同语义 = REST 401，不新增变体）；到期串 = 签发瞬间的
    /// now 时下一拍即失效（`>` 严格比较：find 现算的 now 恒严格晚于该串，
    /// 字符串序即时间序）；None（永久）与建号首枚恒不受影响。
    #[test]
    fn user_tokens_ttl_expiry_filter() {
        let rfc = |dt: chrono::DateTime<chrono::Utc>| {
            dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        let s = tmp_store();
        s.create_user("alice", "hash-created", false, None).unwrap();
        s.issue_token(
            "alice",
            "hash-future",
            "f",
            Some(&rfc(chrono::Utc::now() + chrono::Duration::hours(1))),
        )
        .unwrap();
        s.issue_token(
            "alice",
            "hash-past",
            "p",
            Some(&rfc(chrono::Utc::now() - chrono::Duration::seconds(1))),
        )
        .unwrap();
        s.issue_token("alice", "hash-now", "n", Some(&now_rfc3339()))
            .unwrap();
        s.issue_token("alice", "hash-forever", "x", None).unwrap();

        assert_eq!(
            s.find_user_by_token_hash("hash-future")
                .unwrap()
                .unwrap()
                .username,
            "alice",
            "未到期照常认证"
        );
        assert!(
            s.find_user_by_token_hash("hash-past").unwrap().is_none(),
            "已过期 = 未知 token 同语义（401，不新增变体）"
        );
        assert!(
            s.find_user_by_token_hash("hash-now").unwrap().is_none(),
            "到期即失效（`>` 严格：find 的 now 恒严格晚于到期串）"
        );
        assert!(
            s.find_user_by_token_hash("hash-forever").unwrap().is_some(),
            "永久（NULL）不受影响"
        );
        assert!(
            s.find_user_by_token_hash("hash-created").unwrap().is_some(),
            "建号首枚（create_user None）恒永久"
        );
    }

    /// `create_user` 增
    /// `expires_at`（镜像 issue_token 形态）——JIT 建号首枚同样尊重
    /// TTL。Some：首枚行带到期（原样回读）、过期后认证 None（401 语义）；
    /// None：恒永久（缺省零漂移）。
    #[test]
    fn user_tokens_create_user_respects_ttl() {
        let rfc = |dt: chrono::DateTime<chrono::Utc>| {
            dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        let s = tmp_store();
        s.create_user(
            "vera",
            "hash-jit-ttl",
            false,
            Some(&rfc(chrono::Utc::now() + chrono::Duration::hours(1))),
        )
        .unwrap();
        s.create_user("walt", "hash-jit-forever", false, None)
            .unwrap();
        let toks = s.list_tokens("vera").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "created", "首枚 label 固定");
        assert!(
            toks[0].expires_at.is_some(),
            "JIT + TTL 首枚应带到期（spec §1 勘误）"
        );
        assert!(
            s.find_user_by_token_hash("hash-jit-ttl").unwrap().is_some(),
            "未到期照常认证"
        );
        // 时间伪造过期：直改行到期串为过去时（与 v17 过滤同一面）
        {
            let conn = s.inner.conn.lock().unwrap();
            conn.execute(
                "UPDATE user_tokens SET expires_at = '2000-01-01T00:00:00.000000000Z' \
                 WHERE username = 'vera'",
                [],
            )
            .unwrap();
        }
        assert!(
            s.find_user_by_token_hash("hash-jit-ttl").unwrap().is_none(),
            "过期后 = 未知 token 同语义（401）"
        );
        assert!(
            s.find_user_by_token_hash("hash-jit-forever")
                .unwrap()
                .is_some(),
            "create_user None 首枚恒永久（缺省零漂移）"
        );
    }

    /// list_tokens 带 expires_at（Some 原样回读——RFC3339 串不重写；
    /// None 恒 NULL）；reset 行恒永久（「重置 = 核弹」换发不带 TTL，现状
    /// 零漂移）。
    #[test]
    fn user_tokens_ttl_list_and_reset_permanent() {
        let exp = (chrono::Utc::now() + chrono::Duration::hours(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let s = tmp_store();
        s.create_user("alice", "hash-0", false, None).unwrap();
        s.issue_token("alice", "hash-1", "a", Some(&exp)).unwrap();
        s.issue_token("alice", "hash-2", "b", None).unwrap();
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 3, "建号首枚 + 追加两枚");
        assert_eq!(toks[0].label, "created");
        assert_eq!(
            toks[0].expires_at, None,
            "建号首枚（create_user None）恒永久"
        );
        assert_eq!(
            toks[1].expires_at.as_deref(),
            Some(exp.as_str()),
            "TTL 串原样回读（不重写不重算）"
        );
        assert_eq!(toks[2].expires_at, None, "None 恒 NULL（永久）");

        // reset：吊销全部 + 换发 label="reset" 恒永久行
        s.reset_user_token("alice", "hash-r").unwrap();
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "reset");
        assert_eq!(toks[0].expires_at, None, "reset 行恒永久（零漂移）");
        assert!(s.find_user_by_token_hash("hash-r").unwrap().is_some());
    }

    /// v17 自愈——`user_version=17` 已记账但 expires_at 列被 DROP →
    /// 重开 info + 补列（重放安全）；**行数据不动**（旧 token 照常认证，
    /// 补列恒 NULL = 永久——与 v16 表自愈的「令牌行不恢复」不同面：本自愈
    /// 只补结构、不触行）。
    #[test]
    fn open_self_heals_dropped_expires_at() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            s.create_user("alice", "hash-alice", false, None).unwrap();
            drop(s);
        }
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch("ALTER TABLE user_tokens DROP COLUMN expires_at")
                .unwrap();
        }
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert!(
            s2.find_user_by_token_hash("hash-alice").unwrap().is_some(),
            "自愈补列不丢行（旧 token 照常）"
        );
        let toks = s2.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].expires_at, None, "补列恒 NULL");
    }

    /// v18 自愈——`user_version=18` 已记账但 entity_aliases 被
    /// DROP → 重开 info + 补建**空表**（别名数据不恢复——dream.entity 消歧
    /// 步可再生——表是结构，映射是可再生产物）；版本不重拨；
    /// DAO 随即可用。
    #[test]
    fn open_self_heals_dropped_entity_aliases() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let v: i64 = {
                let c = s.inner.conn.lock().unwrap();
                c.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .unwrap()
            };
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "前置：新库直开即 v18");
            let e = s.upsert_entity("Healed", "personal:hjx", None).unwrap();
            s.link_entity_alias(&e, "heal-alias", "personal:hjx", "dream.entity")
                .unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE entity_aliases").unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            assert!(
                table_exists(&c, "entity_aliases").unwrap(),
                "自愈应补建别名表"
            );
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SQLITE_SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 空表重建：既有别名不恢复（消歧步重扫可再生）；DAO 随即可用
        assert_eq!(
            s2.resolve_entity_alias("heal-alias", "personal:hjx")
                .unwrap(),
            None,
            "别名数据不恢复（表是结构，映射是可再生产物）"
        );
        let e = s2.upsert_entity("Healed", "personal:hjx", None).unwrap();
        s2.link_entity_alias(&e, "heal-alias", "personal:hjx", "dream.entity")
            .unwrap();
        assert_eq!(
            s2.resolve_entity_alias("heal-alias", "personal:hjx")
                .unwrap()
                .unwrap(),
            e
        );
    }

    /// `UNIQUE(scope, alias)` 库级兜底——绕过 DAO 直插重复
    /// (scope, alias) → 约束错（sqlite 形态；PG 面见
    /// `entity_aliases_migration_v17_to_v18_pg` 的直插断言）。DAO 层的
    /// 幂等/异目标语义在 pg.rs dual_tests 参数化锁定。
    #[test]
    fn entity_aliases_unique_constraint_db_backstop() {
        let s = tmp_store();
        let e = s.upsert_entity("PostgreSQL", "personal:hjx", None).unwrap();
        s.link_entity_alias(&e, "pg", "personal:hjx", "dream.entity")
            .unwrap();
        let conn = s.inner.conn.lock().unwrap();
        let r = conn.execute(
            "INSERT INTO entity_aliases (id, canonical_id, alias, source, scope, created_at)
             VALUES ('01DUPLICATE', ?1, 'pg', 'raw-insert', 'personal:hjx',
                     '2026-01-01T00:00:00Z')",
            params![e],
        );
        assert!(r.is_err(), "直插重复 (scope, alias) 应撞 UNIQUE 约束");
    }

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

    /// 最低版本拒绝门（2026-12-02 迁移截断，与 [`open_rejects_future_schema_version`]
    /// 对称）：0 < user_version < SQLITE_SCHEMA_VERSION 的历史中间态库拒绝打开
    /// （含库版本与程序版本），绝不静默盖版本号。
    #[test]
    fn open_rejects_old_schema_version() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.pragma_update(None, "user_version", SQLITE_SCHEMA_VERSION - 1)
                .unwrap();
        }
        let err = match SqliteStore::open(f.path()) {
            Ok(_) => panic!(
                "旧版本库（user_version={}）必须被拒绝门拦截",
                SQLITE_SCHEMA_VERSION - 1
            ),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(msg.contains("过旧"), "消息应说明版本过旧：{msg}");
        assert!(
            msg.contains(&format!("user_version={}", SQLITE_SCHEMA_VERSION - 1)),
            "应含库版本：{msg}"
        );
        // 拒开后不得改写版本号
        {
            let c = SqliteStore::open(f.path()).err();
            assert!(c.is_some(), "重复打开仍拒绝");
            let conn = rusqlite::Connection::open(f.path()).unwrap();
            let ver: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(
                ver,
                SQLITE_SCHEMA_VERSION - 1,
                "拒开后不得改写 user_version"
            );
        }
    }

    #[test]
    fn open_rejects_future_schema_version() {
        // 前向降级守卫：user_version > SQLITE_SCHEMA_VERSION 的库由
        // 更新版本的 LingTai 创建——拒绝降级打开（明确报错含两个版本号），
        // 绝不静默跑旧迁移/回写版本号
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.pragma_update(None, "user_version", SQLITE_SCHEMA_VERSION + 1)
                .unwrap();
        }
        let err = match SqliteStore::open(f.path()) {
            Ok(_) => panic!(
                "未来版本库（user_version={}）必须拒绝降级打开",
                SQLITE_SCHEMA_VERSION + 1
            ),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(msg.contains("拒绝降级"), "消息应说明拒绝降级：{msg}");
        assert!(
            msg.contains(&format!("{}", SQLITE_SCHEMA_VERSION + 1)),
            "应含库版本 {}：{msg}",
            SQLITE_SCHEMA_VERSION + 1
        );
        assert!(
            msg.contains(&format!("{SQLITE_SCHEMA_VERSION}")),
            "应含程序支持版本 {SQLITE_SCHEMA_VERSION}：{msg}"
        );
        // 版本号不得被回写（库保持原样，升级程序回来仍能识别）
        let version: i64 = {
            let c = Connection::open(f.path()).unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(
            version,
            SQLITE_SCHEMA_VERSION + 1,
            "拒开后不得改写 user_version"
        );
    }

    /// 迁移折叠（两段式）现役路冒烟：v25 已记账但**全部结构缺席**的极端
    /// 残态库（空文件手盖章 25——等价于全表被 DROP 后的旧形态库）→ open
    /// 走自愈分支（结构探针序贯收敛：DDL 基线 → mem_vec → … → v16/v17/
    /// v24 列链）应重建出可用 v25 形态且功能照常。dream_state 与 v2 会话
    /// 去重索引是**新库初始化序列专属步**（无自愈探针，折叠前后同语义）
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
            ] {
                conn.execute_batch(probe)
                    .expect("自愈后列应齐（探针序未破坏序贯收敛）");
            }
            let tables: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN \
                     ('memories','transcripts','events','mem_vec','transcript_vec',\
                      'scope_acl','gen_cache','users','user_tokens','memory_edges',\
                      'project_team','handoffs','entities','entity_relations',\
                      'entity_aliases','team_members','scope_meta','webhooks','conflicts')",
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
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "确认无误")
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
            s.set_status("nope", MemoryStatus::Active, "human:hjx", "r")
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
        s.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档")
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
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复活未遂")
            .unwrap_err();
        assert!(matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::IllegalTransition(_))
        ));
        assert_eq!(
            s.get_memory(&m.id).unwrap().unwrap().status,
            MemoryStatus::Archived
        );
        s.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "幂等归档")
            .unwrap();

        // 缺 id 的错误种类保持 NotFound（api 层 404 语义的根）
        assert!(matches!(
            s.update_memory("nope", &nm("x"), "human:hjx", "r")
                .unwrap_err()
                .downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ));
        assert!(matches!(
            s.set_status("nope", MemoryStatus::Active, "human:hjx", "r")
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
            .set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档")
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
        let restored = s.rollback_memory(&m.id, 1, "human:hjx").unwrap();
        assert_eq!(restored.body, "body-v1");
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

    /// `parse_snapshot_full`：`memory_snapshot_json` 产出的 12 键
    /// JSON → [`Memory`] 全字段往返（type/status 串 → enum；tags/sources
    /// Vec；可空键 null 容忍）；必填键缺失 / 坏枚举串 → Invalid。
    #[test]
    fn parse_snapshot_full_roundtrips_twelve_keys() {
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
        };
        let got = parse_snapshot_full(&memory_snapshot_json(&m).unwrap()).unwrap();
        assert_eq!(got, m, "12 键全行往返");

        // 可空键 null 容忍（title / last_accessed_at → None）
        let mut bare = m.clone();
        bare.title = None;
        bare.last_accessed_at = None;
        let got = parse_snapshot_full(&memory_snapshot_json(&bare).unwrap()).unwrap();
        assert_eq!(got, bare, "可空键 null 容忍");

        // 必填键缺失 → Invalid（防脏数据静默成空行）
        let raw = memory_snapshot_json(&m).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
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

    /// 向量表自愈：README「换模型重建向量表」路径
    /// 是 `user_version=5` 已记账但 `mem_vec` 被 DROP → 重开须 info 日志 +
    /// 按当前 open dims 补建**空表**（而非把 no such table 留给 embed 的
    /// 回填写入）；原记忆回到缺向量扫描，`lingtai embed` 直接可回填。
    #[test]
    fn open_self_heals_dropped_mem_vec() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        let m_id = {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            let m = s.add_memory(&nm("自愈前已有记忆")).unwrap();
            s.upsert_vector(&m.id, 2, &[0.6, 0.8]).unwrap();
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
                Some(&view),
                None,
                false,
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
                Some(&alice),
                None,
                false,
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
                Some(&view),
                None,
                false,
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
                Some(&view),
                None,
                false,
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
                Some(r),
                false,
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
            .list_memories_ranged(None, None, None, None, None, None, None, false, 100, 0)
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
                Some(&r),
                false,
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
                Some(&r),
                false,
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
                Some(&r),
                false,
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
                Some(&view),
                Some(&r),
                false,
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
                types, None, scopes, not_types, not_scopes, None, None, false, 100, 0,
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
                false,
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

    // ---- handoffs 交接单——v13 迁移 + CRUD 全链 + 自愈 + reachable ----

    /// 迁移自愈：`user_version=13` 已记账但 handoffs 被 DROP → 重开
    /// info 日志 + 补建（表 + 两索引同事务）；版本不重拨；补建后 DAO 可写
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
                     ('idx_handoffs_inbox', 'idx_handoffs_outbox')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(idx, 2, "两索引应同批补建");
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
                to_user: "bob".into(),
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
                to_user: "bob".into(),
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
        st.set_status(&p1.id, MemoryStatus::Archived, "human:t", "驳回")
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
        st.set_status(&t.id, MemoryStatus::Archived, "human:t", "归档")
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
        st.set_status(&t2.id, MemoryStatus::Archived, "human:t", "归档")
            .unwrap();
        assert!(
            matches!(
                st.apply_memory_proposal(&p.id, "human:t", "批准"),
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
                st.apply_memory_proposal(&t.id, "h", "r"),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "无指针普通行拒"
        );
        assert!(
            matches!(
                st.apply_memory_proposal("01NOPE", "h", "r"),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
            ),
            "提案缺失 NotFound"
        );
        let p = st
            .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
            .unwrap();
        st.apply_memory_proposal(&p.id, "h", "r").unwrap();
        assert!(
            matches!(
                st.apply_memory_proposal(&p.id, "h", "r"),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "已归档提案重放拒"
        );
    }
}
