//! users/token 域双后端等价用例（DAO/锁守卫/TTL）。

use super::harness::*;
use chrono::Utc;
use lingtai_types::model::CoreError;

/// users DAO 双后端等价：create → find_by_token_hash（disabled 过滤）→
/// list username 升序 → reset 旧 hash 失效 → disable/enable 往返 →
/// count_admin → delete 级联清 scope_acl 同名行；缺用户 NotFound。
#[tokio::test]
async fn users_dao_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        use crate::backend::Role;
        assert!(
            b.list_users().await.unwrap().is_empty(),
            "[{name}] 初始应无用户"
        );
        b.create_user("alice", "hash-alice", false, None)
            .await
            .unwrap();
        b.create_user("root", "hash-root", true, None)
            .await
            .unwrap();

        // 认证查询：命中/未命中 + is_admin 语义
        let alice = b
            .find_user_by_token_hash("hash-alice")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(alice.username, "alice", "[{name}]");
        assert!(!alice.is_admin, "[{name}]");
        let root = b
            .find_user_by_token_hash("hash-root")
            .await
            .unwrap()
            .unwrap();
        assert!(root.is_admin, "[{name}]");
        assert!(
            b.find_user_by_token_hash("hash-nope")
                .await
                .unwrap()
                .is_none(),
            "[{name}]"
        );

        // list：username 升序（两后端同形——PG COLLATE "C" vs SQLite BINARY）
        let users = b.list_users().await.unwrap();
        assert_eq!(
            users
                .iter()
                .map(|u| u.username.as_str())
                .collect::<Vec<_>>(),
            vec!["alice", "root"],
            "[{name}] username 升序"
        );

        // 禁用 → 认证失效（disabled_at IS NULL 过滤）；get 管理面仍可见
        b.set_user_disabled("alice", true).await.unwrap();
        assert!(
            b.find_user_by_token_hash("hash-alice")
                .await
                .unwrap()
                .is_none(),
            "[{name}] 禁用即凭证失效"
        );
        let got = b.get_user("alice").await.unwrap().unwrap();
        assert!(got.disabled_at.is_some(), "[{name}] get 可见禁用态");
        // enable 往返
        b.set_user_disabled("alice", false).await.unwrap();
        assert!(
            b.find_user_by_token_hash("hash-alice")
                .await
                .unwrap()
                .is_some(),
            "[{name}] enable 恢复认证"
        );

        // reset：旧 hash 未命中、新 hash 命中（旧 token 即失效——多 token
        // reset_user_token 吊销全部旧令牌 + 签发 label="reset" 新行）
        b.reset_user_token("alice", "hash-alice-2").await.unwrap();
        assert!(
            b.find_user_by_token_hash("hash-alice")
                .await
                .unwrap()
                .is_none(),
            "[{name}] 旧 hash 失效"
        );
        assert!(
            b.find_user_by_token_hash("hash-alice-2")
                .await
                .unwrap()
                .is_some(),
            "[{name}] 新 hash 生效"
        );

        // 缺用户：UPDATE → NotFound（两后端同口径，REST 404）
        for err in [
            b.reset_user_token("ghost", "h").await.unwrap_err(),
            b.set_user_disabled("ghost", true).await.unwrap_err(),
        ] {
            assert!(
                matches!(
                    err.downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(_))
                ),
                "[{name}] 缺用户应 NotFound：{err:#}"
            );
        }

        // 级联清理：同名 user 的 scope_acl 行随删、他人行保留；memories 不动
        b.set_acl("team:eng", "alice", Role::Writer).await.unwrap();
        b.set_acl("team:ops", "bob", Role::Reader).await.unwrap();
        let m = b.add_memory(&nm("users 级联清理锚点")).await.unwrap();
        assert!(
            b.delete_user_cascade_guard_last_admin("alice")
                .await
                .unwrap(),
            "[{name}]"
        );
        let acl = b.list_acl().await.unwrap();
        assert!(
            !acl.iter().any(|r| r.user == "alice"),
            "[{name}] 同名行清理"
        );
        assert!(acl.iter().any(|r| r.user == "bob"), "[{name}] 他人行保留");
        assert!(
            b.get_user("alice").await.unwrap().is_none(),
            "[{name}] 物理删"
        );
        assert!(
            b.get_memory(&m.id).await.unwrap().is_some(),
            "[{name}] memories 软数据不动"
        );
    }
}

/// 最后超管锁死单语句化双后端等价：条件
/// disable/delete 的 rows_affected 判定、非超管恒放行、计数含禁用行、
/// guard 删除级联清理照走——与 sqlite 单测逐断言同口径。
#[tokio::test]
async fn users_lock_guard_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        use crate::backend::Role;
        // 缺行 → false（0 行；404 与锁死的区分归调用方前置 get_user）
        assert!(
            !b.disable_user_guard_last_admin("root").await.unwrap(),
            "[{name}] 缺行 disable 应 0 行"
        );
        assert!(
            !b.delete_user_cascade_guard_last_admin("root")
                .await
                .unwrap(),
            "[{name}] 缺行 delete 应 0 行"
        );

        b.create_user("root", "hash-root", true, None)
            .await
            .unwrap();
        b.create_user("alice", "hash-alice", false, None)
            .await
            .unwrap();
        b.set_acl("team:eng", "alice", Role::Writer).await.unwrap();
        // 唯一超管行：两动作均拒且无副作用
        assert!(
            !b.disable_user_guard_last_admin("root").await.unwrap(),
            "[{name}] 唯一超管禁用被拒"
        );
        assert!(
            b.get_user("root")
                .await
                .unwrap()
                .unwrap()
                .disabled_at
                .is_none(),
            "[{name}] 拒绝无副作用"
        );
        assert!(
            !b.delete_user_cascade_guard_last_admin("root")
                .await
                .unwrap(),
            "[{name}] 唯一超管删除被拒"
        );
        assert!(b.get_user("root").await.unwrap().is_some(), "[{name}]");

        // 非超管恒放行；重复禁仍 true
        assert!(
            b.disable_user_guard_last_admin("alice").await.unwrap(),
            "[{name}] 非超管不受锁"
        );
        assert!(
            b.disable_user_guard_last_admin("alice").await.unwrap(),
            "[{name}] 重复禁仍放行"
        );

        // 第二超管在账：root 可禁、root2 可删；root 成唯一（已禁用）
        // 超管行后仍锁（计数含禁用行）
        b.create_user("root2", "hash-root2", true, None)
            .await
            .unwrap();
        assert!(
            b.disable_user_guard_last_admin("root").await.unwrap(),
            "[{name}] 第二超管在账可禁 root"
        );
        assert!(
            b.delete_user_cascade_guard_last_admin("root2")
                .await
                .unwrap(),
            "[{name}] root 在账可删 root2"
        );
        assert!(
            !b.disable_user_guard_last_admin("root").await.unwrap(),
            "[{name}] 唯一已禁用超管仍锁"
        );

        // guard 删除级联清理照走
        assert!(
            b.delete_user_cascade_guard_last_admin("alice")
                .await
                .unwrap(),
            "[{name}]"
        );
        assert!(
            !b.list_acl()
                .await
                .unwrap()
                .iter()
                .any(|r| r.user == "alice"),
            "[{name}] 同名 ACL 行级联清理"
        );
    }
}

// ---- user_tokens 多 token DAO 双后端等价（v16）----

/// user_tokens DAO 双后端等价：issue/list（id 升序 = 签发序）/revoke
/// （幂等、username 定域、互不踢）/reset（核弹 + label "reset"）/
/// set_user_admin（锁死单语句条件判定）/disable 全 token 齐失效/
/// delete 级联清令牌行；`TokenRecord` 无 hash 字段（编译期锁——
/// 与 sqlite 单测逐断言同口径）。
#[tokio::test]
async fn user_tokens_dao_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // issue/list/revoke 往返 + 多 token 并存
        b.create_user("alice", "hash-created", false, None)
            .await
            .unwrap();
        assert!(
            matches!(
                b.issue_token("ghost", "hash-x", "a", None)
                    .await
                    .unwrap_err()
                    .downcast_ref::<CoreError>(),
                Some(CoreError::NotFound(_))
            ),
            "[{name}] 缺用户签发应 NotFound"
        );
        let id1 = b.issue_token("alice", "hash-a", "a", None).await.unwrap();
        let id2 = b.issue_token("alice", "hash-b", "b", None).await.unwrap();
        assert!(id2 > id1, "[{name}] 自增 id（升序 = 签发序）");
        let toks = b.list_tokens("alice").await.unwrap();
        assert_eq!(
            toks.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(),
            vec!["created", "a", "b"],
            "[{name}] 建号首枚 + 两枚追加，id 升序"
        );
        for hh in ["hash-created", "hash-a", "hash-b"] {
            assert_eq!(
                b.find_user_by_token_hash(hh)
                    .await
                    .unwrap()
                    .unwrap()
                    .username,
                "alice",
                "[{name}] 多 token 并存认证各自命中（{hh}）"
            );
        }
        assert_eq!(b.revoke_token("alice", id1).await.unwrap(), 1, "[{name}]");
        assert!(
            b.find_user_by_token_hash("hash-a").await.unwrap().is_none(),
            "[{name}] 吊销即失效"
        );
        assert!(
            b.find_user_by_token_hash("hash-b").await.unwrap().is_some(),
            "[{name}] 另一枚照常（互不踢）"
        );
        assert_eq!(
            b.revoke_token("alice", id1).await.unwrap(),
            0,
            "[{name}] 幂等 0"
        );
        b.create_user("bob", "hash-bob", false, None).await.unwrap();
        assert_eq!(
            b.revoke_token("bob", id2).await.unwrap(),
            0,
            "[{name}] 跨用户吊销定向拒绝"
        );
        assert!(
            b.find_user_by_token_hash("hash-b").await.unwrap().is_some(),
            "[{name}]"
        );

        // reset 核弹：旧令牌全失效、新 hash 生效、单行 label "reset"
        b.reset_user_token("alice", "hash-new").await.unwrap();
        for hh in ["hash-created", "hash-b"] {
            assert!(
                b.find_user_by_token_hash(hh).await.unwrap().is_none(),
                "[{name}] reset 后旧 token 全失效（{hh}）"
            );
        }
        assert_eq!(
            b.find_user_by_token_hash("hash-new")
                .await
                .unwrap()
                .unwrap()
                .username,
            "alice",
            "[{name}] 新 hash 生效"
        );
        let toks = b.list_tokens("alice").await.unwrap();
        assert_eq!(toks.len(), 1, "[{name}] reset 后单行");
        assert_eq!(toks[0].label, "reset", "[{name}]");
        assert!(
            matches!(
                b.reset_user_token("ghost", "h")
                    .await
                    .unwrap_err()
                    .downcast_ref::<CoreError>(),
                Some(CoreError::NotFound(_))
            ),
            "[{name}] 缺用户 reset 应 NotFound"
        );
        assert!(
            b.issue_token("alice", "hash-bob", "dup", None)
                .await
                .is_err(),
            "[{name}] token_hash UNIQUE 拒绝重复"
        );

        // set_user_admin：唯一超管降级锁死 / 二号在账放行 / 升级恒放行
        b.create_user("root", "hash-root", true, None)
            .await
            .unwrap();
        assert!(
            !b.set_user_admin("root", false).await.unwrap(),
            "[{name}] 唯一超管降级被锁"
        );
        assert!(
            b.find_user_by_token_hash("hash-root")
                .await
                .unwrap()
                .unwrap()
                .is_admin,
            "[{name}] 拒绝即无副作用"
        );
        b.create_user("root2", "hash-root2", true, None)
            .await
            .unwrap();
        assert!(
            b.set_user_admin("root", false).await.unwrap(),
            "[{name}] 二号在账，降 root 放行"
        );
        assert!(
            !b.find_user_by_token_hash("hash-root")
                .await
                .unwrap()
                .unwrap()
                .is_admin,
            "[{name}] 降级生效（认证查询即见）"
        );
        assert!(
            b.set_user_admin("alice", true).await.unwrap(),
            "[{name}] 升级恒放行"
        );
        assert!(
            b.find_user_by_token_hash("hash-new")
                .await
                .unwrap()
                .unwrap()
                .is_admin,
            "[{name}]"
        );
        assert!(
            !b.set_user_admin("ghost", true).await.unwrap(),
            "[{name}] 缺行 0 行（false）"
        );

        // disable：该用户全部 token 齐失效（认证 JOIN 过滤）；行保留
        b.issue_token("alice", "hash-a2", "a", None).await.unwrap();
        b.set_user_disabled("alice", true).await.unwrap();
        for hh in ["hash-new", "hash-a2"] {
            assert!(
                b.find_user_by_token_hash(hh).await.unwrap().is_none(),
                "[{name}] 禁用即全部 token 失效（{hh}）"
            );
        }
        assert_eq!(
            b.list_tokens("alice").await.unwrap().len(),
            2,
            "[{name}] 令牌行保留（失效在认证面）"
        );

        // delete_user_cascade_guard_last_admin：user_tokens 行随删
        assert!(
            b.delete_user_cascade_guard_last_admin("alice")
                .await
                .unwrap(),
            "[{name}]"
        );
        assert!(
            b.list_tokens("alice").await.unwrap().is_empty(),
            "[{name}] 级联清理令牌行"
        );
        assert!(
            b.get_user("alice").await.unwrap().is_none(),
            "[{name}] 物理删"
        );
    }
}

/// token TTL 双后端等价（v17）——带 TTL 签发（未到期照常 /
/// 已过期 None = 401 语义 / 到期即失效 `>` 严格）；None 永久与建号首枚
/// 不受影响；list 带 expires_at（Some 原样回读、None NULL）；reset 行
/// 恒永久；create_user + TTL（spec §1 勘误：JIT 首枚同样尊重 TTL；
/// 与 sqlite 单测逐断言同口径）。
#[tokio::test]
async fn user_tokens_ttl_equivalent_across_backends() {
    let rfc = |dt: chrono::DateTime<Utc>| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let h = harness().await;
    for (name, b) in &h.cases {
        let exp = rfc(Utc::now() + chrono::Duration::hours(1));
        b.create_user("alice", "hash-created", false, None)
            .await
            .unwrap();
        b.issue_token("alice", "hash-future", "f", Some(&exp))
            .await
            .unwrap();
        b.issue_token(
            "alice",
            "hash-past",
            "p",
            Some(&rfc(Utc::now() - chrono::Duration::seconds(1))),
        )
        .await
        .unwrap();
        b.issue_token("alice", "hash-now", "n", Some(&rfc(Utc::now())))
            .await
            .unwrap();
        b.issue_token("alice", "hash-forever", "x", None)
            .await
            .unwrap();

        assert_eq!(
            b.find_user_by_token_hash("hash-future")
                .await
                .unwrap()
                .unwrap()
                .username,
            "alice",
            "[{name}] 未到期照常认证"
        );
        assert!(
            b.find_user_by_token_hash("hash-past")
                .await
                .unwrap()
                .is_none(),
            "[{name}] 已过期 = 未知 token 同语义（401）"
        );
        assert!(
            b.find_user_by_token_hash("hash-now")
                .await
                .unwrap()
                .is_none(),
            "[{name}] 到期即失效（`>` 严格）"
        );
        assert!(
            b.find_user_by_token_hash("hash-forever")
                .await
                .unwrap()
                .is_some(),
            "[{name}] 永久（NULL）不受影响"
        );
        assert!(
            b.find_user_by_token_hash("hash-created")
                .await
                .unwrap()
                .is_some(),
            "[{name}] 建号首枚（create_user None）恒永久"
        );

        // list：expires_at 如实（Some 原样回读 / None NULL）
        let toks = b.list_tokens("alice").await.unwrap();
        assert_eq!(toks.len(), 5, "[{name}] 建号首枚 + 追加四枚");
        assert_eq!(toks[0].expires_at, None, "[{name}] 建号首枚恒 NULL");
        assert_eq!(
            toks[1].expires_at.as_deref(),
            Some(exp.as_str()),
            "[{name}] TTL 串原样回读"
        );
        assert_eq!(toks[4].expires_at, None, "[{name}] None 恒 NULL");

        // reset：换发行恒永久（零漂移）
        b.reset_user_token("alice", "hash-r").await.unwrap();
        let toks = b.list_tokens("alice").await.unwrap();
        assert_eq!(toks.len(), 1, "[{name}] reset 收口单行");
        assert_eq!(toks[0].label, "reset");
        assert_eq!(toks[0].expires_at, None, "[{name}] reset 行恒永久");
        assert!(
            b.find_user_by_token_hash("hash-r").await.unwrap().is_some(),
            "[{name}] reset 新枚可用"
        );

        // spec §1 勘误（协调器裁定 2026-11-26）：create_user 增
        // expires_at（镜像 issue_token）——JIT 建号首枚同样尊重 TTL。
        // Some：首枚带到期、未到期认证通过、过期（过去时串）→ None；
        // None：恒永久（与 sqlite 单测 user_tokens_create_user_respects_ttl
        // 逐断言同口径）
        b.create_user(
            "vera",
            "hash-jit-future",
            false,
            Some(&rfc(Utc::now() + chrono::Duration::hours(1))),
        )
        .await
        .unwrap();
        b.create_user(
            "walt",
            "hash-jit-past",
            false,
            Some(&rfc(Utc::now() - chrono::Duration::seconds(1))),
        )
        .await
        .unwrap();
        let toks = b.list_tokens("vera").await.unwrap();
        assert_eq!(toks.len(), 1, "[{name}] JIT 单枚");
        assert_eq!(toks[0].label, "created", "[{name}] 首枚 label 固定");
        assert!(
            toks[0].expires_at.is_some(),
            "[{name}] JIT + TTL 首枚应带到期"
        );
        assert!(
            b.find_user_by_token_hash("hash-jit-future")
                .await
                .unwrap()
                .is_some(),
            "[{name}] JIT 未到期照常认证"
        );
        assert!(
            b.find_user_by_token_hash("hash-jit-past")
                .await
                .unwrap()
                .is_none(),
            "[{name}] JIT 已过期 = 401 语义"
        );
        b.create_user("walt2", "hash-jit-forever", false, None)
            .await
            .unwrap();
        assert!(
            b.find_user_by_token_hash("hash-jit-forever")
                .await
                .unwrap()
                .is_some(),
            "[{name}] create_user None 首枚恒永久（缺省零漂移）"
        );
    }
}

// ---- memory_edges 三法双后端等价（迁移 v11 +
// 递归 CTE；canonical 纯函数表测在 backend.rs） ----

/// 档案清空语义双后端等价：`Some("")` = 清空落 NULL（读回 `None`，
/// 不存空串）；`None` = 不改；`Some(v)` = 设值。
#[tokio::test]
async fn update_user_profile_clear_stores_null_equivalently() {
    let h = harness().await;
    for (name, b) in &h.cases {
        b.create_user("prof", "hash-prof", false, None)
            .await
            .unwrap();
        b.update_user_profile("prof", Some("显示名"), Some("a@b.c"))
            .await
            .unwrap();
        let row = b
            .get_user("prof")
            .await
            .unwrap()
            .expect("[{name}] 档案行在场");
        assert_eq!(row.display_name.as_deref(), Some("显示名"), "[{name}]");
        assert_eq!(row.email.as_deref(), Some("a@b.c"), "[{name}]");

        // 清空：落 NULL，未传字段不动
        assert!(
            b.update_user_profile("prof", Some(""), None).await.unwrap(),
            "[{name}]"
        );
        let row = b.get_user("prof").await.unwrap().unwrap();
        assert_eq!(row.display_name, None, "[{name}] 清空落 NULL，不存空串");
        assert_eq!(row.email.as_deref(), Some("a@b.c"), "[{name}] 未传字段不动");

        // 已清空后再省略该字段：保持 NULL；另一字段清空
        assert!(
            b.update_user_profile("prof", None, Some("")).await.unwrap(),
            "[{name}]"
        );
        let row = b.get_user("prof").await.unwrap().unwrap();
        assert_eq!(row.display_name, None, "[{name}] 省略 = 不改（保持 NULL）");
        assert_eq!(row.email, None, "[{name}] 清空落 NULL");

        // 设值往返
        b.update_user_profile("prof", Some("新名字"), None)
            .await
            .unwrap();
        let row = b.get_user("prof").await.unwrap().unwrap();
        assert_eq!(row.display_name.as_deref(), Some("新名字"), "[{name}]");
    }
}
