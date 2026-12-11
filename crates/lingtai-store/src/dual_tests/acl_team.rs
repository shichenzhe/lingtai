//! acl 与 project_team/team_members/scope_meta 双后端等价用例。

use super::harness::*;
use lingtai_types::model::CoreError;

/// ACL DAO 双后端等价：list 空 → set → UPSERT 覆盖 → list (scope,user)
/// 升序 → delete 幂等（缺行 Ok）→ 非法入参 Invalid。
#[tokio::test]
async fn acl_roundtrip_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::{AclRow, Role};
    for (name, b) in &h.cases {
        assert!(
            b.list_acl().await.unwrap().is_empty(),
            "[{name}] 初始应无 ACL 行"
        );
        b.set_acl("team:eng", "alice", Role::Reader).await.unwrap();
        b.set_acl("team:eng", "bob", Role::Writer).await.unwrap();
        b.set_acl("personal:hjx", "carol", Role::Admin)
            .await
            .unwrap();
        // UPSERT：同 (scope,user) 覆盖 role
        b.set_acl("team:eng", "alice", Role::Admin).await.unwrap();
        assert_eq!(
            b.list_acl().await.unwrap(),
            vec![
                AclRow {
                    scope: "personal:hjx".into(),
                    user: "carol".into(),
                    role: Role::Admin,
                },
                AclRow {
                    scope: "team:eng".into(),
                    user: "alice".into(),
                    role: Role::Admin,
                },
                AclRow {
                    scope: "team:eng".into(),
                    user: "bob".into(),
                    role: Role::Writer,
                },
            ],
            "[{name}] list 按 (scope, user) 升序"
        );

        // delete 幂等：缺行 Ok 空转
        b.delete_acl("team:eng", "alice").await.unwrap();
        b.delete_acl("team:eng", "alice").await.unwrap();
        let rest = b.list_acl().await.unwrap();
        assert_eq!(rest.len(), 2, "[{name}]");
        assert!(!rest.iter().any(|r| r.user == "alice"), "[{name}]");

        // 非法入参：空 scope/user、Role::None → Invalid（与 sqlite 同口径）
        for (scope, user, role) in [
            ("", "alice", Role::Reader),
            ("team:eng", "", Role::Reader),
            ("team:eng", "bob", Role::None),
        ] {
            let err = b.set_acl(scope, user, role).await.unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "[{name}] set_acl({scope:?},{user:?},{role:?}) 应 Invalid：{err:#}"
            );
        }
    }
}

// ---- team_members + scope_meta 双后端等价（迁移 v15 + DAO） ----

/// 成员/档位 DAO 双后端等价：list 空 → upsert 两成员（覆盖一次）
/// + 两档位 → list（team/scope 升序）→ delete ghost 幂等 → list 同形。
/// 行集字段级相等断言（created_at/modified_at 两后端各自生成、按既有
/// 等价测试惯例忽略——TEXT RFC3339 同形口径见 [`MIGRATE_V15`]）。
#[tokio::test]
async fn team_members_scope_meta_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::{Role, TeamMemberRow, Visibility};
    for (name, b) in &h.cases {
        assert!(
            b.list_team_members().await.unwrap().is_empty(),
            "[{name}] 初始应无成员行"
        );
        assert!(
            b.list_scope_meta().await.unwrap().is_empty(),
            "[{name}] 初始应无档位行"
        );

        // upsert 两成员（覆盖一次）+ 两档位
        b.upsert_team_member("team:alpha", "alice", Role::Reader)
            .await
            .unwrap();
        b.upsert_team_member("team:alpha", "bob", Role::Writer)
            .await
            .unwrap();
        b.upsert_team_member("team:alpha", "alice", Role::Admin)
            .await
            .unwrap(); // UPSERT：同 (team,user) 覆盖 role
        b.upsert_scope_meta("project:beta", Visibility::Internal, None, None)
            .await
            .unwrap();
        b.upsert_scope_meta("team:alpha", Visibility::Private, None, None)
            .await
            .unwrap();

        // list：team 升序 / scope 升序（两后端同形——PG COLLATE "C" vs
        // SQLite BINARY）；时间戳除外按惯例忽略
        let members = b.list_team_members().await.unwrap();
        let member_keys: Vec<(String, String, Role)> = members
            .iter()
            .map(|r: &TeamMemberRow| (r.team.clone(), r.user.clone(), r.role))
            .collect();
        assert_eq!(
            member_keys,
            vec![
                ("team:alpha".into(), "alice".into(), Role::Admin),
                ("team:alpha".into(), "bob".into(), Role::Writer),
            ],
            "[{name}] 成员行 (team, user, role) 升序 + 覆盖生效"
        );
        let scopes = b.list_scope_meta().await.unwrap();
        let scope_keys: Vec<(String, Visibility)> = scopes
            .iter()
            .map(|r| (r.scope.clone(), r.visibility))
            .collect();
        assert_eq!(
            scope_keys,
            vec![
                ("project:beta".into(), Visibility::Internal),
                ("team:alpha".into(), Visibility::Private),
            ],
            "[{name}] 档位行 (scope, visibility) 升序"
        );

        // delete 幂等：缺行 Ok 空转（ghost 行不存在）
        b.delete_team_member("team:ghost", "ghost").await.unwrap();
        b.delete_scope_meta("project:ghost").await.unwrap();
        let members2 = b.list_team_members().await.unwrap();
        assert_eq!(members2.len(), 2, "[{name}] ghost 删除不影响既有行");
        let scopes2 = b.list_scope_meta().await.unwrap();
        assert_eq!(scopes2.len(), 2, "[{name}] ghost 删除不影响既有行");

        // 真删一行 → list 收缩（字段级往返闭环）
        b.delete_team_member("team:alpha", "bob").await.unwrap();
        b.delete_scope_meta("project:beta").await.unwrap();
        let member_keys2: Vec<(String, String)> = b
            .list_team_members()
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.team, r.user))
            .collect();
        assert_eq!(
            member_keys2,
            vec![("team:alpha".to_string(), "alice".to_string())],
            "[{name}] 删后成员行收缩"
        );
        let scope_keys2: Vec<String> = b
            .list_scope_meta()
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.scope)
            .collect();
        assert_eq!(
            scope_keys2,
            vec!["team:alpha".to_string()],
            "[{name}] 删后档位行收缩"
        );
    }
}

/// scope_meta 名称列双后端等价：upsert 带 name → list 回读；再 upsert 为
/// 全行覆盖（name / note 显式 None = 清空，visibility 同步改档）。
#[tokio::test]
async fn scope_meta_name_roundtrip_equivalent_across_backends() {
    let h = harness().await;
    use crate::backend::Visibility;
    for (name, b) in &h.cases {
        b.upsert_scope_meta(
            "team:eng",
            Visibility::Internal,
            Some("平台工程"),
            Some("后端团队"),
        )
        .await
        .unwrap();
        let row = b.list_scope_meta().await.unwrap().pop().unwrap();
        assert_eq!(row.name.as_deref(), Some("平台工程"), "[{name}] name 往返");
        assert_eq!(row.note.as_deref(), Some("后端团队"), "[{name}] note 往返");

        b.upsert_scope_meta("team:eng", Visibility::Private, Some("平台部"), None)
            .await
            .unwrap();
        let row = b.list_scope_meta().await.unwrap().pop().unwrap();
        assert_eq!(
            (row.visibility, row.name.as_deref(), row.note.as_deref()),
            (Visibility::Private, Some("平台部"), None),
            "[{name}] UPSERT 全行覆盖"
        );
    }
}

// ---- 行级可见谓词四通道 SQL 下推（两后端 list_memories_ranged） ----

// ---- users DAO 双后端等价（迁移 v8 + 认证过滤 + 级联清理） ----
