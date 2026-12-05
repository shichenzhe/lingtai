//! users 表迁移 v8 + 多 token DAO（v16/v17 TTL）+ 别名自愈
use super::*;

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
    let rfc =
        |dt: chrono::DateTime<chrono::Utc>| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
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
    let rfc =
        |dt: chrono::DateTime<chrono::Utc>| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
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
