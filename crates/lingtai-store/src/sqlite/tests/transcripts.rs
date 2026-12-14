//! transcripts（upsert 三态/owner 范围/列表投影）
use super::*;

// ---- transcripts 按 (machine, session_id) upsert + 迁移 v2 ----

pub(super) fn nt(session_id: &str, content: &str) -> NewTranscript {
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
pub(super) fn nt_owner(owner: &str, session_id: &str, content: &str) -> NewTranscript {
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

// ---- memory_edges（存量边表的自愈；边 DAO 已随记忆边图谱退役） ----

/// ⑦ 迁移自愈：`user_version=11` 已记账但 memory_edges 被 DROP →
/// 重开补建（表 + idx_edges_dst 同批）；版本不重拨；补建后表可写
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
    // 补建后表可写可读（空表形态；边 DAO 已退役，走直 SQL）
    let x = s2.add_memory(&nm("自愈后锚甲")).unwrap();
    let y = s2.add_memory(&nm("自愈后锚乙")).unwrap();
    seed_edge(&s2, &x.id, &y.id);
    assert_eq!(edges_touching(&s2, &x.id), 1);
}

/// 迁移自愈：`user_version=14` 已记账但实体两表被 DROP → 重开单事务补建
/// （两表 + idx_entity_relations_dst 同批）、版本不重拨；补建后 DAO 可写——空表重建，
/// 既有实体/关系不恢复（`ent:o:` 水位不丢，`entity` pass 只抽水位之后的新记忆）。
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

/// 测试夹具：直插一条存量 memory_edges 行（边 DAO 已随记忆边图谱退役；
/// 清除类路径的用例改用直插，canonical 存储序由本函数保证）。
pub(super) fn seed_edge(s: &SqliteStore, a: &str, z: &str) {
    let (src, dst) = if a <= z { (a, z) } else { (z, a) };
    let c = s.inner.conn.lock().unwrap();
    c.execute(
        "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
         VALUES (?1, ?2, 0.5, 'rule:knn', '2026-01-01T00:00:00Z')",
        rusqlite::params![src, dst],
    )
    .unwrap();
}

/// 测试夹具：memory_edges 里触达 `id` 的行数直查（任一端命中）。
pub(super) fn edges_touching(s: &SqliteStore, id: &str) -> i64 {
    let c = s.inner.conn.lock().unwrap();
    c.query_row(
        "SELECT COUNT(*) FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
        rusqlite::params![id],
        |r| r.get(0),
    )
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
