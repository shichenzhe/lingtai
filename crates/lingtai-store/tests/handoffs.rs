//! handoffs DAO 双后端等价用例（M46 Task 2）：同一行为断言函数分别对
//! `SqliteStore` / `PgStore` 断言——语义、状态机、错误映射、排序约定
//! 两后端同形是本任务核心交付。断言集 = Task 1 sqlite 内测（sqlite.rs
//! tests 模块）的行为全集：CRUD 全链（建单初态 pending、服务端 ULID/
//! created_at）+ 状态机（pending→accepted→done、同态重复拒）+ 同工作位
//! 拒 / 同人跨机放行 + done 收权后活跃过滤不含 + direction 非法拒 +
//! `created_at DESC, id ASC` 排序 + reachable 正反四元 + redirect 改派
//! （清 to_machine/agent）+ cancelled 封 closed_at + 终态再动拒 +
//! username 白名单拒 + parent 悬空/在场 + get 往返（JSON 列完整）+
//! 超管全量（空切片 = 不过滤）+ 损坏 note JSON 显式报错。
//!
//! 团队池单（Task 3）：claim CAS 三面（物化 to_user + accepted_at、
//! to_team 保留、终态拒、缺行 NotFound）+ 列表池单支（in 含池单 / 零团队
//! 与他队不可见 / out 不含 / all 含 / 认领后持续可见 / done 收窄）+
//! reachable 池单支（pending 成员放行、认领后回到 to_user 第一支）+
//! redirect 保留 to_team + validators 恰一项锁定 + to_team 悬空拒绝
//!（存在判据 = 花名册行 ∨ scope_meta 行，teams_list 根集合同源）。
//!
//! PG 臂沿 `LINGTAI_TEST_PG_DSN` env 门控先例（project_team.rs /
//! pg.rs dual_tests 的 skip-warn 模式）：未设 → 跳过并告警，默认路径
//! 零依赖 PG；sqlite 用例无条件跑（临时目录隔离）。dims=2 + tantivy
//! 逃生舱与既有 PG 夹具同口径（15436 pgvector 容器无 pg_search）。
//! handoffs 无 DAO 删除口（交接单底账只进不出），PG 臂 pre-clean 用
//! 直连池 `DELETE FROM handoffs`（测试专用，断言集与 sqlite 侧逐字
//! 同形的前提）。

use lingtai_store::backend::{Role, StoreBackend, Visibility};
use lingtai_types::model::{CoreError, HandoffStatus, NewHandoff};

/// PG 臂串行锁（R-M3-7 单测试库）：tokio Mutex 跨 await 持有，handoffs
/// 的 pre-clean/断言窗口互不交叠（PG 测试库共享，残留互踩防）。
static PG_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---- 夹具（Task 1 同款形态：struct 字面量逐字段可调） ----

/// note 四键齐全值（get 往返的 JSON 完整性锚）。
fn note_full() -> serde_json::Value {
    serde_json::json!({"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"})
}

/// note 四键齐空值（校验只看键在，不看值）。
fn note_empty() -> serde_json::Value {
    serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""})
}

/// 跨用户主单夹具：alice → bob，machine/agent 标注齐全，三 JSON 列
/// 非空形态（docs 带 name/path/content、memory_snapshots 带快照体、
/// session_refs 带 mac-1/abc 授权对）。
fn nh_cross_user() -> NewHandoff {
    NewHandoff {
        from_user: "alice".into(),
        from_machine: Some("mac-1".into()),
        from_agent: Some("claude-code".into()),
        to_user: Some("bob".into()),
        to_team: None,
        to_machine: None,
        to_agent: None,
        note: note_full(),
        docs: serde_json::json!([{"name":"spec.md","path":"docs/spec.md","content":"# spec"}]),
        memory_snapshots: serde_json::json!([{"id":"01X","type":"semantic","title":"t","body":"b","src_scope":"personal:alice"}]),
        session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
        parent_handoff_id: None,
    }
}

/// 最小单夹具：四 JSON 列空形态（note 四键齐、其余 `[]`）、无身份标注。
fn nh_minimal(from: &str, to: &str) -> NewHandoff {
    NewHandoff {
        from_user: from.into(),
        from_machine: None,
        from_agent: None,
        to_user: Some(to.into()),
        to_team: None,
        to_machine: None,
        to_agent: None,
        note: note_empty(),
        docs: serde_json::json!([]),
        memory_snapshots: serde_json::json!([]),
        session_refs: serde_json::json!([]),
        parent_handoff_id: None,
    }
}

/// 团队池单夹具：from → `team:<code>` 池（to_user 恒空），session_refs
/// 带 mac-1/abc 授权对（reachable 池单支的命中键）。
fn nh_pool(from: &str, team: &str) -> NewHandoff {
    NewHandoff {
        from_user: from.into(),
        from_machine: Some("mac-1".into()),
        from_agent: None,
        to_user: None,
        to_team: Some(team.into()),
        to_machine: None,
        to_agent: None,
        note: note_empty(),
        docs: serde_json::json!([]),
        memory_snapshots: serde_json::json!([]),
        session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
        parent_handoff_id: None,
    }
}

/// 注册团队（花名册行路径——存在判据第一臂）。
async fn seed_team_member(sb: &dyn StoreBackend, team: &str, user: &str) {
    sb.upsert_team_member(team, user, Role::Writer)
        .await
        .unwrap();
}

/// 注册空团队（仅 scope_meta 行——存在判据第二臂，空团队是合法注册
/// 形态）。
async fn seed_team_scope_meta(sb: &dyn StoreBackend, team: &str) {
    sb.upsert_scope_meta(team, Visibility::Internal, Some("t"), None)
        .await
        .unwrap();
}

// ---- 共享行为断言函数（两臂逐字同形调用） ----

/// 断言 `CoreError::Invalid`（dao 面 anyhow::Result——downcast 先例）。
fn assert_invalid(err: anyhow::Error, what: &str) {
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "{what} 应 Invalid：{err:#}"
    );
}

/// Task 1 `handoff_v13_migration_and_crud` 等价体（迁移面由 pg.rs 内测
/// 与 connect 链覆盖，此处验 CRUD/状态机/同工作位/方向过滤/收权/排序）。
async fn assert_crud_state_machine_lists(sb: &dyn StoreBackend) {
    // 建单：跨用户，服务端 id/created_at、pending 初态
    let h = sb.create_handoff(&nh_cross_user()).await.unwrap();
    assert_eq!(h.status, HandoffStatus::Pending);
    assert!(!h.id.is_empty());
    assert!(!h.created_at.is_empty());
    // 状态机：pending → accepted，封 accepted_at 不封 closed_at
    let h2 = sb
        .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
        .await
        .unwrap();
    assert_eq!(h2.status, HandoffStatus::Accepted);
    assert!(h2.accepted_at.is_some());
    assert!(h2.closed_at.is_none(), "accepted 不封 closed_at");
    // 非法转移：accepted → accepted 同态重复拒（Invalid）
    let err = sb
        .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
        .await
        .unwrap_err();
    assert_invalid(err, "同态重复转移");
    // 同工作位 400（Invalid）
    let err = sb
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: Some("mac-1".into()),
            from_agent: None,
            to_user: Some("alice".into()),
            to_team: None,
            to_machine: Some("mac-1".into()),
            to_agent: None,
            ..nh_minimal("alice", "alice")
        })
        .await
        .unwrap_err();
    assert_invalid(err, "同工作位建单");
    // 同人跨机合法（machine 不同）
    let cross_machine = sb
        .create_handoff(&NewHandoff {
            from_machine: Some("mac-1".into()),
            to_machine: Some("mac-2".into()),
            ..nh_minimal("alice", "alice")
        })
        .await
        .unwrap();
    // direction 非法值拒（Invalid）
    let err = sb
        .list_handoffs("alice", &[], "sideways", &[])
        .await
        .unwrap_err();
    assert_invalid(err, "direction 非法值");
    // 列表方向 + 活跃 status 过滤（alice 的 outbox 同时含同人跨机单）
    let inbox = sb
        .list_handoffs(
            "bob",
            &[],
            "in",
            &[HandoffStatus::Pending, HandoffStatus::Accepted],
        )
        .await
        .unwrap();
    assert_eq!(inbox.len(), 1);
    let out = sb
        .list_handoffs(
            "alice",
            &[],
            "out",
            &[HandoffStatus::Pending, HandoffStatus::Accepted],
        )
        .await
        .unwrap();
    assert_eq!(out.len(), 2, "跨用户单 + 同人跨机单都在 alice 的 outbox");
    assert!(out.iter().any(|r| r.id == h.id));
    // done 收权后活跃过滤不含（并封 closed_at）
    let h3 = sb
        .set_handoff_status(&h.id, HandoffStatus::Done, "alice")
        .await
        .unwrap();
    assert_eq!(h3.status, HandoffStatus::Done);
    assert!(h3.closed_at.is_some());
    let inbox2 = sb
        .list_handoffs(
            "bob",
            &[],
            "in",
            &[HandoffStatus::Pending, HandoffStatus::Accepted],
        )
        .await
        .unwrap();
    assert!(inbox2.is_empty());
    // 排序约定 `created_at DESC, id ASC`（最新在前）：时间戳严格递增
    // （10ms 间隔）下全量 outbox 三单按新→旧排列
    std::thread::sleep(std::time::Duration::from_millis(10));
    let newer = sb
        .create_handoff(&nh_minimal("alice", "bob"))
        .await
        .unwrap();
    let out_all = sb.list_handoffs("alice", &[], "out", &[]).await.unwrap();
    assert_eq!(out_all.len(), 3, "无状态过滤 = 全状态（done 也在）");
    assert_eq!(out_all[0].id, newer.id, "created_at DESC 最新在前");
    assert_eq!(out_all[1].id, cross_machine.id);
    assert_eq!(out_all[2].id, h.id, "最旧的 done 单排最后");
}

/// Task 1 `handoff_reachable_positive_and_negative_gates` 等价体：活跃
/// 单四元全中 → true；任一不匹配或单已终态（done 收权）→ false。
async fn assert_reachable_gates(sb: &dyn StoreBackend) {
    let h = sb.create_handoff(&nh_cross_user()).await.unwrap();
    // 活跃单 + 四元全中
    assert!(
        sb.handoff_reachable("bob", &[], "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
    // to_user 不匹配（非受赠人）
    assert!(
        !sb.handoff_reachable("carol", &[], "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
    // from_user 不匹配（row_owner 非发起人）
    assert!(
        !sb.handoff_reachable("bob", &[], "carol", "mac-1", "abc")
            .await
            .unwrap()
    );
    // session_refs 元组不命中（machine / session_id 各自不中）
    assert!(
        !sb.handoff_reachable("bob", &[], "alice", "mac-2", "abc")
            .await
            .unwrap()
    );
    assert!(
        !sb.handoff_reachable("bob", &[], "alice", "mac-1", "xyz")
            .await
            .unwrap()
    );
    // done 收权后不再放行（状态机：pending→accepted→done 两步走）
    sb.set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
        .await
        .unwrap();
    sb.set_handoff_status(&h.id, HandoffStatus::Done, "alice")
        .await
        .unwrap();
    assert!(
        !sb.handoff_reachable("bob", &[], "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
}

/// Task 1 `handoff_redirect_cancel_all_and_parent_guards` 等价体：
/// parent 悬空/在场 → get 往返（JSON 列完整）→ "all" 方向并集 →
/// 超管全量（空切片 = 不过滤 + 状态过滤）→ redirect 改派（清
/// to_machine/agent）→ cancelled 封 closed_at → 终态再动拒 →
/// username 白名单拒 → get 未命中 None。
async fn assert_redirect_cancel_all_parent(sb: &dyn StoreBackend) {
    let mut h = nh_cross_user();
    h.to_machine = Some("mac-9".into());
    let h = sb.create_handoff(&h).await.unwrap();
    // parent 悬空拒绝
    let err = sb
        .create_handoff(&NewHandoff {
            from_user: "bob".into(),
            to_user: Some("carol".into()),
            to_team: None,
            parent_handoff_id: Some("ghost".into()),
            ..nh_minimal("bob", "carol")
        })
        .await
        .unwrap_err();
    assert_invalid(err, "parent 悬空");
    // parent 在场 → 续交链合法（bob 再交 carol）
    let child = sb
        .create_handoff(&NewHandoff {
            from_user: "bob".into(),
            to_user: Some("carol".into()),
            to_team: None,
            parent_handoff_id: Some(h.id.clone()),
            ..nh_minimal("bob", "carol")
        })
        .await
        .unwrap();
    assert_eq!(child.parent_handoff_id.as_deref(), Some(h.id.as_str()));
    // get 往返：JSON 列完整
    let got = sb.get_handoff(&h.id).await.unwrap().unwrap();
    assert_eq!(got.note, h.note);
    assert_eq!(got.session_refs, h.session_refs);
    assert_eq!(got.to_machine.as_deref(), Some("mac-9"));
    // get 未命中 → None
    assert!(sb.get_handoff("ghost").await.unwrap().is_none());
    // "all" 方向：bob 两向并集 = 收件箱 h + 发件箱 child
    let all = sb
        .list_handoffs("bob", &[], "all", &[HandoffStatus::Pending])
        .await
        .unwrap();
    assert_eq!(all.len(), 2, "all = in ∪ out");
    // 超管全量：空切片 = 不过滤，两单都在；状态过滤同语义
    let everything = sb.list_handoffs_all(&[]).await.unwrap();
    assert_eq!(everything.len(), 2);
    let pendings = sb
        .list_handoffs_all(&[HandoffStatus::Pending])
        .await
        .unwrap();
    assert_eq!(pendings.len(), 2);
    // redirect 改派：to_user 换新、to_machine/to_agent 清空（R-M46-4-2：
    // expect 态 CAS——serve 按"授权判定时所读状态"传期望态）
    let redirected = sb
        .redirect_handoff(&h.id, "carol", HandoffStatus::Pending, "bob")
        .await
        .unwrap();
    assert_eq!(redirected.to_user.as_deref(), Some("carol"));
    assert_eq!(redirected.to_machine, None);
    assert_eq!(redirected.to_agent, None);
    assert_eq!(
        sb.list_handoffs("carol", &[], "in", &[HandoffStatus::Pending])
            .await
            .unwrap()
            .len(),
        2,
        "carol 收件箱 = 改派单 + 续交单"
    );
    // cancelled：pending → cancelled 合法并封 closed_at（未接手不留 accepted_at）
    let cancelled = sb
        .set_handoff_status(&child.id, HandoffStatus::Cancelled, "bob")
        .await
        .unwrap();
    assert_eq!(cancelled.status, HandoffStatus::Cancelled);
    assert!(cancelled.closed_at.is_some());
    assert!(
        cancelled.accepted_at.is_none(),
        "未接手撤单不留 accepted_at"
    );
    // 终态再动一律拒：cancelled → accepted / cancelled 都 Invalid
    for to in [HandoffStatus::Accepted, HandoffStatus::Cancelled] {
        let err = sb
            .set_handoff_status(&child.id, to, "bob")
            .await
            .unwrap_err();
        assert_invalid(err, &format!("终态 → {to:?}"));
    }
    let err = sb
        .redirect_handoff(&child.id, "dave", HandoffStatus::Pending, "bob")
        .await
        .unwrap_err();
    assert_invalid(err, "终态 redirect");
    // R-M46-4-2 CAS 拒绝用例（并发语义模拟）：期望态与当前态不符 →
    // Invalid（0 行命中——serve 转 409，客户端重读重判）
    // - 期望 accepted 实际 pending（当前单尚未被接手）
    let err = sb
        .redirect_handoff(&h.id, "dave", HandoffStatus::Accepted, "bob")
        .await
        .unwrap_err();
    assert_invalid(err, "CAS 拒绝：期望 accepted 实际 pending");
    // - 期望 pending 实际 accepted（并发 accept 翻态后旧读值的 redirect
    //   被拦——from 绕过"accepted 仅超管"授权窗的竞窗收口）
    sb.set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
        .await
        .unwrap();
    let err = sb
        .redirect_handoff(&h.id, "dave", HandoffStatus::Pending, "bob")
        .await
        .unwrap_err();
    assert_invalid(err, "CAS 拒绝：期望 pending 实际 accepted");
    // CAS 命中：expect=accepted 与当前一致 → 改派成功（accepted 态
    // redirect 的 store 路径）
    let accepted_redirect = sb
        .redirect_handoff(&h.id, "dave", HandoffStatus::Accepted, "bob")
        .await
        .unwrap();
    assert_eq!(accepted_redirect.to_user.as_deref(), Some("dave"));
    // redirect username 白名单（大写拒——同 serve auth::valid_username 口径）
    let err = sb
        .redirect_handoff(&h.id, "Carol", HandoffStatus::Accepted, "bob")
        .await
        .unwrap_err();
    assert_invalid(err, "username 白名单外");
}

/// 损坏 note 读面断言（corruption 写入方式两臂各异，读取行为同形）：
/// 解析失败显式报错，错误链含定位（`bad note json`——sqlite from_sql_conv
/// / PG CoreError::Invalid 同文案）。
async fn assert_corrupt_note_fails_loudly(sb: &dyn StoreBackend, id: &str) {
    let err = sb.get_handoff(id).await.unwrap_err();
    let chain = format!("{err:#}");
    assert!(
        chain.contains("bad note json"),
        "损坏 note 应显式报错（得 {chain}）"
    );
}

// ---- R-M46-3-2：reachable 脏行对称（session_refs 形态脏行 → false 不报错） ----

/// 脏行注入值（session_refs 列直改——DAO 无写坏口，历史脏行/手工改动
/// 路径的直写模拟，corrupt note 同款）：
/// - MIXED：对象元素在前、尾随非对象元素（数字/字符串）——干净键仍须
///   命中（谓词不误伤）；
/// - PURE：数组里只有非对象元素；
/// - NONARRAY：整列非数组（标量）——sqlite json_each 单行标量提取 NULL；
///   PG `jsonb_array_elements` 原样会报 cannot extract（守卫谓词收口为
///   false）。
const DIRTY_MIXED_REFS: &str = r#"[{"machine":"mac-1","session_id":"abc"}, 42, "oops"]"#;
const DIRTY_PURE_REFS: &str = r#"[42]"#;
const DIRTY_NONARRAY_REFS: &str = r#"42"#;

/// 三张脏行靶单（建单走 DAO 合法形态，注入在后）：mixed（alice→bob）/
/// pure（alice→carol）/ nonarray（alice→dave）——to_user 各异使
/// reachable 断言逐行隔离。
async fn create_dirty_targets(sb: &dyn StoreBackend) -> (String, String, String) {
    let mixed = sb.create_handoff(&nh_cross_user()).await.unwrap().id;
    let pure = sb
        .create_handoff(&nh_minimal("alice", "carol"))
        .await
        .unwrap()
        .id;
    let nonarray = sb
        .create_handoff(&nh_minimal("alice", "dave"))
        .await
        .unwrap()
        .id;
    (mixed, pure, nonarray)
}

/// 脏行对称断言（两臂逐字同形）：reachable 全路径不报错——干净键仍
/// true（谓词不误伤），脏元素/脏列各键 false。
async fn assert_reachable_dirty_rows_no_error(sb: &dyn StoreBackend) {
    // mixed 行的对象元素仍命中（防御谓词不误伤干净键）
    assert!(
        sb.handoff_reachable("bob", &[], "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
    // 各脏行非命中键 → false 不报错（nonarray 行是 PG 修复前会报
    // cannot extract elements 的那条）
    assert!(
        !sb.handoff_reachable("bob", &[], "alice", "mac-2", "abc")
            .await
            .unwrap()
    );
    assert!(
        !sb.handoff_reachable("carol", &[], "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
    assert!(
        !sb.handoff_reachable("dave", &[], "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
}

// ---- 团队池单（Task 3）：claim CAS / 列表池单支 / reachable 池单支 ----

/// 断言 `CoreError::NotFound`（claim 缺行路径）。
fn assert_not_found(err: anyhow::Error, what: &str) {
    assert!(
        matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ),
        "{what} 应 NotFound：{err:#}"
    );
}

/// 池单认领三面：CAS 成功物化（status/to_user/accepted_at/to_team 保留）
/// → 终态再 claim 拒（仅 pending 可）→ 缺行 NotFound。
async fn assert_claim_pool_handoff(sb: &dyn StoreBackend) {
    seed_team_member(sb, "team:x", "bob").await;
    let h = sb
        .create_handoff(&nh_pool("alice", "team:x"))
        .await
        .unwrap();
    assert_eq!(h.status, HandoffStatus::Pending);
    assert_eq!(h.to_user, None, "池单认领前 to_user 恒空");
    // 认领成功：accepted + to_user 物化 claimer + 封 accepted_at +
    // to_team 保留（池单出身标记，团队持续可见的依据）
    let c = sb.claim_handoff(&h.id, "bob", "bob").await.unwrap();
    assert_eq!(c.status, HandoffStatus::Accepted);
    assert_eq!(c.to_user.as_deref(), Some("bob"));
    assert!(c.accepted_at.is_some());
    assert!(c.closed_at.is_none());
    assert_eq!(c.to_team.as_deref(), Some("team:x"), "认领后 to_team 保留");
    // CAS：同单再 claim → Invalid（非 pending 拒——并发认领竞争的另一
    // 侧在 serve 面转 409）
    let err = sb.claim_handoff(&h.id, "carol", "carol").await.unwrap_err();
    assert_invalid(err, "已认领单再 claim");
    // 缺行 → NotFound
    let err = sb
        .claim_handoff("01nohandoffghostid", "bob", "bob")
        .await
        .unwrap_err();
    assert_not_found(err, "claim 缺行");
}

/// 池单列表支：in 收件箱含池单（零团队=旧态不可见 / 非本队不可见）/
/// out 不含 / all 全含 / 认领后团队持续可见（accepted 仍见）/ done 收窄。
async fn assert_list_pool_support(sb: &dyn StoreBackend) {
    seed_team_member(sb, "team:x", "bob").await;
    let pool = sb
        .create_handoff(&nh_pool("alice", "team:x"))
        .await
        .unwrap();
    let directed = sb
        .create_handoff(&nh_minimal("bob", "carol"))
        .await
        .unwrap();
    let teams = vec!["team:x".to_string()];
    let active = [HandoffStatus::Pending, HandoffStatus::Accepted];
    // in + my_teams：bob 收件箱 = alice 的池单（bob 发给 carol 的定向单
    // 是 out 向，不进收件箱）
    let inbox = sb
        .list_handoffs("bob", &teams, "in", &active)
        .await
        .unwrap();
    assert_eq!(inbox.len(), 1, "收件箱只含池单");
    assert_eq!(inbox[0].id, pool.id);
    // 零团队（my_teams 空）= 旧态：池单不可见
    assert!(
        sb.list_handoffs("bob", &[], "in", &active)
            .await
            .unwrap()
            .is_empty(),
        "零团队不见池单"
    );
    // 非本队（my_teams 指他队）同样不可见
    let other = vec!["team:y".to_string()];
    assert!(
        sb.list_handoffs("bob", &other, "in", &active)
            .await
            .unwrap()
            .is_empty(),
        "他队团队不见 team:x 池单"
    );
    // out 不含池单支
    let out = sb
        .list_handoffs("bob", &teams, "out", &active)
        .await
        .unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].id, directed.id);
    // all = 两向并集 + 池单支
    let all = sb
        .list_handoffs("bob", &teams, "all", &active)
        .await
        .unwrap();
    assert_eq!(all.len(), 2, "all 含池单支");
    // 空 statuses = 不过滤（in/all × 非空 my_teams × 空 statuses 的缺格：
    // 此刻库内两单均 pending，与 active 过滤结果同形——收满参数矩阵）
    let no_status = sb.list_handoffs("bob", &teams, "in", &[]).await.unwrap();
    assert_eq!(no_status.len(), 1, "空 statuses 的 in 不过滤");
    let no_status = sb.list_handoffs("bob", &teams, "all", &[]).await.unwrap();
    assert_eq!(no_status.len(), 2, "空 statuses 的 all 不过滤");
    // 认领后团队持续可见（accepted 态池单支仍命中——变的只是所有权）
    sb.claim_handoff(&pool.id, "carol", "carol").await.unwrap();
    let claimed = sb
        .list_handoffs("bob", &teams, "in", &active)
        .await
        .unwrap();
    assert_eq!(claimed.len(), 1, "认领后（accepted）团队成员仍可见池单");
    assert_eq!(claimed[0].to_user.as_deref(), Some("carol"));
    // done 收窄：终态后池单支不再命中（活跃态才可见）
    sb.set_handoff_status(&pool.id, HandoffStatus::Done, "carol")
        .await
        .unwrap();
    assert!(
        sb.list_handoffs("bob", &teams, "in", &active)
            .await
            .unwrap()
            .is_empty(),
        "done 池单从池单支收窄"
    );
}

/// reachable 池单支：pending 池单团队成员放行（预览上下文）/ 零团队
/// 与他队不放行 / 认领后非接手成员不放行、接手人走 to_user 第一支。
async fn assert_reachable_pool(sb: &dyn StoreBackend) {
    seed_team_member(sb, "team:x", "bob").await;
    let h = sb
        .create_handoff(&nh_pool("alice", "team:x"))
        .await
        .unwrap();
    let teams = vec!["team:x".to_string()];
    // pending 池单 + 团队成员四元命中 → 放行
    assert!(
        sb.handoff_reachable("bob", &teams, "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
    // 零团队（my_teams 空）→ 池单支恒 false
    assert!(
        !sb.handoff_reachable("bob", &[], "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
    // 他队 → 不放行
    let other = vec!["team:y".to_string()];
    assert!(
        !sb.handoff_reachable("bob", &other, "alice", "mac-1", "abc")
            .await
            .unwrap()
    );
    // 认领后：to_user 物化，非接手成员的第二支不中（to_user 已非 NULL）
    sb.claim_handoff(&h.id, "bob", "bob").await.unwrap();
    assert!(
        !sb.handoff_reachable("carol", &teams, "alice", "mac-1", "abc")
            .await
            .unwrap(),
        "认领后非接手成员不放行"
    );
    assert!(
        sb.handoff_reachable("bob", &teams, "alice", "mac-1", "abc")
            .await
            .unwrap(),
        "接手人走 to_user 第一支放行"
    );
}

/// redirect 保留 to_team（池出身的定向单）：改写 to_user、清
/// to_machine/to_agent 沿现状，to_team 不撤（团队仍可见）。
async fn assert_redirect_keeps_team(sb: &dyn StoreBackend) {
    seed_team_member(sb, "team:x", "bob").await;
    let mut nh = nh_pool("alice", "team:x");
    nh.to_machine = Some("mac-9".into());
    let h = sb.create_handoff(&nh).await.unwrap();
    let r = sb
        .redirect_handoff(&h.id, "carol", HandoffStatus::Pending, "alice")
        .await
        .unwrap();
    assert_eq!(r.to_user.as_deref(), Some("carol"));
    assert_eq!(r.to_machine, None);
    assert_eq!(r.to_agent, None);
    assert_eq!(
        r.to_team.as_deref(),
        Some("team:x"),
        "redirect 保留 to_team（池出身标记）"
    );
}

/// Task 2 validators 池单形态锁定：恰一项（都空拒/同传拒）+ 形态白名单
/// （person: 前缀拒 / 大写 code 拒）+ 定向单旧态合法。
async fn assert_validators_pool_shape(sb: &dyn StoreBackend) {
    // 都空 → Invalid（无投递目标；serve 缺省物化在 NewHandoff 构造前）
    let mut both_empty = nh_minimal("alice", "bob");
    both_empty.to_user = None;
    both_empty.to_team = None;
    let err = sb.create_handoff(&both_empty).await.unwrap_err();
    assert_invalid(err, "to_user/to_team 都空");
    // 同传 → Invalid（一单一个投递目标）
    let mut both = nh_pool("alice", "team:x");
    both.to_user = Some("bob".into());
    let err = sb.create_handoff(&both).await.unwrap_err();
    assert_invalid(err, "to_user/to_team 同传");
    // 形态：非 team: 前缀 → Invalid
    let err = sb
        .create_handoff(&nh_pool("alice", "person:x"))
        .await
        .unwrap_err();
    assert_invalid(err, "to_team 非 team: 前缀");
    // 形态：大写 code → Invalid
    let err = sb
        .create_handoff(&nh_pool("alice", "team:UPPER"))
        .await
        .unwrap_err();
    assert_invalid(err, "to_team 大写 code");
    // 定向单旧态合法
    sb.create_handoff(&nh_minimal("alice", "bob"))
        .await
        .unwrap();
}

/// 池单团队悬空拒绝：存在判据 = 花名册行 ∨ scope_meta 行（teams_list
/// 根集合同源）——两臂各自的正例 + 双缺负例。
async fn assert_create_pool_team_dangling(sb: &dyn StoreBackend) {
    // 花名册行注册（第一臂）
    seed_team_member(sb, "team:x", "bob").await;
    sb.create_handoff(&nh_pool("alice", "team:x"))
        .await
        .unwrap();
    // scope_meta 行注册（第二臂——空团队是合法注册形态）
    seed_team_scope_meta(sb, "team:empty").await;
    sb.create_handoff(&nh_pool("alice", "team:empty"))
        .await
        .unwrap();
    // 双缺 → Invalid（团队悬空拒绝，parent 悬空同款）
    let err = sb
        .create_handoff(&nh_pool("alice", "team:ghost"))
        .await
        .unwrap_err();
    assert_invalid(err, "to_team 团队悬空");
}

// ---- PG 臂夹具 ----

/// PG 臂 setup（project_team.rs 先例 + handoffs 无 DAO 删除口的适配）：
/// `PgStore::connect`（迁移链随连推进/自愈）+ 直连池 `DELETE FROM
/// handoffs` pre-clean（跨用例残留清零——断言集与 sqlite 臂逐字同形的
/// 前提；handoffs 底账 DAO 只进不出，直连 DELETE 仅测试专用）。
async fn pg_arm(dsn: &str) -> lingtai_store::pg::PgStore {
    let store =
        lingtai_store::pg::PgStore::connect(dsn, 2, lingtai_store::pg::Bm25Backend::Tantivy)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
    let pool = sqlx::PgPool::connect(dsn).await.expect("pre-clean 直连池");
    sqlx::query("DELETE FROM handoffs")
        .execute(&pool)
        .await
        .expect("pre-clean DELETE handoffs");
    pool.close().await;
    store
}

// ---- sqlite 臂（无条件跑，临时目录隔离） ----

#[tokio::test]
async fn handoff_crud_state_machine_lists_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_crud_state_machine_lists(&store).await;
}

#[tokio::test]
async fn handoff_reachable_positive_and_negative_gates_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_reachable_gates(&store).await;
}

#[tokio::test]
async fn handoff_redirect_cancel_all_parent_guards_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_redirect_cancel_all_parent(&store).await;
}

/// 损坏 note 注入（sqlite 臂）：store 落盘后经 rusqlite 直连改坏列——
/// DAO 无写坏口，历史脏行/手工改动路径的直写模拟（Task 1 内测同款）。
#[tokio::test]
async fn handoff_corrupt_note_json_fails_loudly_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let store = lingtai_store::sqlite::SqliteStore::open(&path).unwrap();
    let h = store
        .create_handoff(&nh_minimal("alice", "bob"))
        .await
        .unwrap();
    drop(store);
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute(
            "UPDATE handoffs SET note = '{bad json' WHERE id = ?1",
            rusqlite::params![h.id],
        )
        .unwrap();
    }
    let store2 = lingtai_store::sqlite::SqliteStore::open(&path).unwrap();
    assert_corrupt_note_fails_loudly(&store2, &h.id).await;
}

// ---- PG 臂（LINGTAI_TEST_PG_DSN 门控，未设 skip-warn） ----

#[tokio::test]
async fn handoff_crud_state_machine_lists_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG CRUD 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_crud_state_machine_lists(&store).await;
}

#[tokio::test]
async fn handoff_reachable_positive_and_negative_gates_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG reachable 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_reachable_gates(&store).await;
}

#[tokio::test]
async fn handoff_redirect_cancel_all_parent_guards_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG redirect 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_redirect_cancel_all_parent(&store).await;
}

/// 损坏 note 注入（PG 臂）：直连池 UPDATE 改坏列（同一脏行路径）。
#[tokio::test]
async fn handoff_corrupt_note_json_fails_loudly_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG 损坏 JSON 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    let h = store
        .create_handoff(&nh_minimal("alice", "bob"))
        .await
        .unwrap();
    let pool = sqlx::PgPool::connect(&dsn).await.expect("注入用直连池");
    sqlx::query("UPDATE handoffs SET note = '{bad json' WHERE id = $1")
        .bind(&h.id)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    assert_corrupt_note_fails_loudly(&store, &h.id).await;
}

/// 脏行注入（sqlite 臂）：rusqlite 直改 session_refs 列（store 落盘后
/// 二连接 UPDATE——corrupt note 同款路径）。
#[tokio::test]
async fn handoff_reachable_dirty_rows_no_error_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let store = lingtai_store::sqlite::SqliteStore::open(&path).unwrap();
    let (mixed, pure, nonarray) = create_dirty_targets(&store).await;
    drop(store);
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        for (refs, id) in [
            (DIRTY_MIXED_REFS, &mixed),
            (DIRTY_PURE_REFS, &pure),
            (DIRTY_NONARRAY_REFS, &nonarray),
        ] {
            c.execute(
                "UPDATE handoffs SET session_refs = ?1 WHERE id = ?2",
                rusqlite::params![refs, id],
            )
            .unwrap();
        }
    }
    let store2 = lingtai_store::sqlite::SqliteStore::open(&path).unwrap();
    assert_reachable_dirty_rows_no_error(&store2).await;
}

/// 脏行注入（PG 臂）：直连池 UPDATE 同款路径。
#[tokio::test]
async fn handoff_reachable_dirty_rows_no_error_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG reachable 脏行用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    let (mixed, pure, nonarray) = create_dirty_targets(&store).await;
    let pool = sqlx::PgPool::connect(&dsn).await.expect("脏行注入用直连池");
    for (refs, id) in [
        (DIRTY_MIXED_REFS, &mixed),
        (DIRTY_PURE_REFS, &pure),
        (DIRTY_NONARRAY_REFS, &nonarray),
    ] {
        sqlx::query("UPDATE handoffs SET session_refs = $1 WHERE id = $2")
            .bind(refs)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    pool.close().await;
    assert_reachable_dirty_rows_no_error(&store).await;
}

// ---- 团队池单臂（Task 3：claim CAS / 列表 / reachable / redirect / 校验 / 悬空） ----

#[tokio::test]
async fn handoff_claim_pool_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_claim_pool_handoff(&store).await;
}

#[tokio::test]
async fn handoff_list_pool_support_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_list_pool_support(&store).await;
}

#[tokio::test]
async fn handoff_reachable_pool_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_reachable_pool(&store).await;
}

#[tokio::test]
async fn handoff_redirect_keeps_team_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_redirect_keeps_team(&store).await;
}

#[tokio::test]
async fn handoff_validators_pool_shape_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_validators_pool_shape(&store).await;
}

#[tokio::test]
async fn handoff_create_pool_team_dangling_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    assert_create_pool_team_dangling(&store).await;
}

#[tokio::test]
async fn handoff_claim_pool_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG 池单认领用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_claim_pool_handoff(&store).await;
}

#[tokio::test]
async fn handoff_list_pool_support_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG 池单列表用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_list_pool_support(&store).await;
}

#[tokio::test]
async fn handoff_reachable_pool_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG 池单放行用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_reachable_pool(&store).await;
}

#[tokio::test]
async fn handoff_redirect_keeps_team_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG 池单 redirect 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_redirect_keeps_team(&store).await;
}

#[tokio::test]
async fn handoff_validators_pool_shape_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG 池单校验用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_validators_pool_shape(&store).await;
}

#[tokio::test]
async fn handoff_create_pool_team_dangling_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，handoffs PG 池单悬空用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = pg_arm(&dsn).await;
    assert_create_pool_team_dangling(&store).await;
}
