//! escape_like/sources 前缀 + dream_state/scope_acl/team v15 自愈
use super::*;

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
    lt.upsert_scope_meta("team:eng", Visibility::Private, None, None)
        .await
        .unwrap();
    lt.upsert_scope_meta("team:eng", Visibility::Internal, None, None)
        .await
        .unwrap();
    assert_eq!(
        lt.list_scope_meta().await.unwrap()[0].visibility,
        Visibility::Internal
    );
    lt.delete_scope_meta("team:eng").await.unwrap();
    assert!(lt.list_scope_meta().await.unwrap().is_empty());
    // 自愈：DROP 后重开补建空表
    lt.upsert_scope_meta("project:x", Visibility::Private, None, None)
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

/// v27 结构自愈：`scope_meta.name` 列被 DROP（DBA 残态，版本账不动）→
/// 重开补列；既有档位行保留、显示名随列去（补列恒 NULL = 界面回落代码
/// 段，管理面可重填）；版本账不重拨。
#[tokio::test]
async fn scope_meta_name_self_heal_readds_dropped_column() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.sqlite");
    {
        let lt: std::sync::Arc<dyn StoreBackend> = Arc::new(SqliteStore::open(&path).unwrap());
        lt.upsert_scope_meta(
            "team:eng",
            Visibility::Internal,
            Some("平台工程"),
            Some("备注"),
        )
        .await
        .unwrap();
    }
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute("ALTER TABLE scope_meta DROP COLUMN name", [])
        .unwrap();
    let before: i64 = raw
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    drop(raw);
    let s2 = SqliteStore::open(&path).unwrap();
    let rows = s2.list_scope_meta().unwrap();
    assert_eq!(rows.len(), 1, "自愈行数据不动");
    assert_eq!(rows[0].scope, "team:eng");
    assert_eq!(rows[0].name, None, "显示名随列去（补列恒 NULL）");
    assert_eq!(rows[0].note.as_deref(), Some("备注"));
    let after: i64 = s2
        .inner
        .conn
        .lock()
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after, before, "自愈不拨版本账");
    // 补列后 DAO 可写显示名
    s2.upsert_scope_meta(
        "team:eng",
        Visibility::Internal,
        Some("平台部"),
        Some("备注"),
    )
    .unwrap();
    let rows = s2.list_scope_meta().unwrap();
    assert_eq!(rows[0].name.as_deref(), Some("平台部"));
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
