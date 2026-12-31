//! 直连面按角色访问团队库的用例：角色矩阵、private 档位、个人域判主、
//! 超管与无身份零漂移（直调工具方法，SQLite 临时库）。

use super::*;
use crate::direct::DirectBackend;
use lingtai_memory::Lingtai;
use lingtai_store::backend::{Role, Visibility};
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory, NewTranscript};
use lingtai_types::pointer::content_hash16;
use rmcp::model::ErrorCode;
use std::sync::Arc;

fn id(user: &str, is_super: bool) -> IdentityPart {
    IdentityPart(Some(MemIdentity {
        user: user.into(),
        is_super,
    }))
}

async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let srv = MemServer::new(
        Arc::new(DirectBackend::with_defaults(lt.clone())),
        "personal:default",
    );
    (srv, lt, dir)
}

/// 底账直造 active 行（种子不经被测工具面）。
async fn seed(lt: &Lingtai, scope: &str, body: &str) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.to_string(),
        title: None,
        body: body.to_string(),
        confidence: 0.8,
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

/// 底账直造一条已触发的提醒行（消费确认的观察前提）。
async fn seed_due_fired(lt: &Lingtai, scope: &str, body: &str) -> Memory {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: Some("2020-01-01T00:00:00Z".into()),
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    lt.store
        .fire_due_triggers(
            std::slice::from_ref(&m.id),
            &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        )
        .await
        .unwrap();
    m
}

fn search(scope: Option<&str>) -> Parameters<MemorySearchParams> {
    Parameters(MemorySearchParams {
        query: "rolematrix".into(),
        type_: None,
        scope: scope.map(Into::into),
        since: None,
        until: None,
        as_of: None,
    })
}

fn add(scope: Option<&str>, body: &str) -> Parameters<MemoryAddParams> {
    Parameters(MemoryAddParams {
        r#type: "episodic".into(),
        body: body.to_string(),
        title: None,
        scope: scope.map(Into::into),
        tags: None,
        sources: None,
        confidence: None,
        expires_at: None,
        trigger_at: None,
        occurred_at: None,
    })
}

fn get(id: &str) -> Parameters<MemoryGetParams> {
    Parameters(MemoryGetParams { id: id.into() })
}

fn edit(id: &str) -> Parameters<MemoryEditParams> {
    Parameters(MemoryEditParams {
        id: id.into(),
        body: Some("按角色写入的修正正文。".into()),
        title: None,
        tags: None,
        confidence: None,
    })
}

fn deprecate(id: &str) -> Parameters<MemoryDeprecateParams> {
    Parameters(MemoryDeprecateParams {
        id: id.into(),
        reason: "按角色提出的废弃理由。".into(),
    })
}

fn ack(id: &str) -> Parameters<ReminderAckParams> {
    Parameters(ReminderAckParams { id: id.into() })
}

/// 角色拒绝断言：invalid_params + 「身份无权」+ 所需角色名。
fn assert_denied<T>(res: Result<T, ErrorData>, ctx: &str, needed: &str) {
    let err = res.err().unwrap_or_else(|| panic!("{ctx} 须被拒绝"));
    assert_eq!(
        err.code,
        ErrorCode::INVALID_PARAMS,
        "{ctx} 须 invalid_params"
    );
    assert!(
        err.message.contains("身份无权") && err.message.contains(needed),
        "{ctx} 文案：{}",
        err.message
    );
}

/// 检索命中的 scope 列表（升序，便于比较集合）。
async fn hit_scopes(srv: &MemServer, who: IdentityPart, scope: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = srv
        .memory_search(search(scope), who)
        .await
        .unwrap()
        .0
        .hits
        .into_iter()
        .map(|h| h.scope)
        .collect();
    out.sort();
    out
}
/// 内部档位的团队库：每个已认证用户可读；写与确认按 ACL 行的角色。
#[tokio::test]
async fn internal_team_is_readable_by_every_user_and_writable_by_role() {
    let (srv, lt, _dir) = server().await;
    let eng_a = seed(&lt, "team:eng", "rolematrix 团队库样本甲").await;
    let eng_b = seed(&lt, "team:eng", "rolematrix 团队库样本乙").await;
    seed(&lt, "personal:alice", "rolematrix 他人库样本").await;
    lt.store
        .set_acl("team:eng", "wanda", Role::Writer)
        .await
        .unwrap();
    lt.store
        .set_acl("team:eng", "omar", Role::Admin)
        .await
        .unwrap();

    // 没有任何授权的 bob：读得到团队库，读不到他人个人库，写不进
    let bob = id("bob", false);
    assert_eq!(
        hit_scopes(&srv, bob.clone(), None).await,
        ["team:eng", "team:eng"],
        "缺省检索 = 本人可见的全部行"
    );
    for scope in ["team:eng", "team:eng*", " team:eng "] {
        assert_eq!(
            hit_scopes(&srv, bob.clone(), Some(scope)).await,
            ["team:eng", "team:eng"],
            "scope {scope:?} 可读"
        );
    }
    assert!(
        srv.memory_get(get(&eng_a.id), bob.clone())
            .await
            .unwrap()
            .0
            .is_some(),
        "团队库的行可读"
    );
    assert_denied(
        srv.memory_search(search(Some("personal:alice")), bob.clone())
            .await,
        "他人个人库检索",
        "reader",
    );
    assert_denied(
        srv.memory_add(
            add(Some("team:eng"), "rolematrix 被拒写入样本"),
            bob.clone(),
        )
        .await,
        "reader 新增",
        "writer",
    );
    assert_denied(
        srv.memory_edit(edit(&eng_a.id), bob.clone()).await,
        "reader 提案编辑",
        "writer",
    );
    assert_denied(
        srv.memory_deprecate(deprecate(&eng_a.id), bob.clone())
            .await,
        "reader 提案弃用",
        "writer",
    );
    assert_denied(
        srv.reminder_ack(ack(&eng_a.id), bob).await,
        "reader 确认提醒",
        "admin",
    );
    assert_eq!(
        hit_scopes(&srv, id("root", true), None).await,
        ["personal:alice", "team:eng", "team:eng"],
        "超管全库可见"
    );

    // writer：能新增与提案，不能确认提醒
    let wanda = id("wanda", false);
    let added = srv
        .memory_add(add(Some("team:eng"), "rolematrix 写入样本"), wanda.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(added.scope, "team:eng");
    assert_eq!(added.status, "pending", "团队库新增留 pending");
    let proposal = srv
        .memory_edit(edit(&eng_b.id), wanda.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(proposal.status, "pending", "团队库提案留人审");
    assert_eq!(proposal.sources, vec![format!("lt:edit:{}", eng_b.id)]);
    assert_eq!(
        lt.get(&eng_b.id).await.unwrap().unwrap().body,
        "rolematrix 团队库样本乙",
        "目标行正文不被提案改动"
    );
    assert_denied(
        srv.reminder_ack(ack(&eng_a.id), wanda).await,
        "writer 确认提醒",
        "admin",
    );

    // admin：能确认提醒
    let fired = seed_due_fired(&lt, "team:eng", "rolematrix 团队库到期事项").await;
    let acked = srv
        .reminder_ack(ack(&fired.id), id("omar", false))
        .await
        .unwrap()
        .0;
    assert_eq!(acked.acked, 1, "团队 Admin 可确认提醒");
}

/// private 档位的团队库：非成员不可见，成员按成员角色。
#[tokio::test]
async fn private_team_is_closed_to_non_members() {
    let (srv, lt, _dir) = server().await;
    lt.store
        .upsert_scope_meta("team:sec", Visibility::Private, None, None)
        .await
        .unwrap();
    lt.store
        .upsert_team_member("team:sec", "beck", Role::Reader)
        .await
        .unwrap();
    let sec = seed(&lt, "team:sec", "rolematrix 私有团队样本").await;

    assert!(
        hit_scopes(&srv, id("bob", false), None).await.is_empty(),
        "非成员的缺省检索看不到 private 团队"
    );
    assert_denied(
        srv.memory_search(search(Some("team:sec")), id("bob", false))
            .await,
        "非成员检索 private 团队",
        "reader",
    );
    assert_denied(
        srv.memory_get(get(&sec.id), id("bob", false)).await,
        "非成员读 private 团队的行",
        "reader",
    );

    let beck = id("beck", false);
    assert_eq!(
        hit_scopes(&srv, beck.clone(), Some("team:sec")).await,
        ["team:sec"],
        "成员可读"
    );
    assert_eq!(hit_scopes(&srv, beck.clone(), None).await, ["team:sec"]);
    assert_denied(
        srv.memory_add(add(Some("team:sec"), "rolematrix 被拒写入样本"), beck)
            .await,
        "reader 成员新增",
        "writer",
    );
}

/// 个人域：他人库没有 ACL 行一律拒绝；有行按行上的角色；尾星仍不可存储。
#[tokio::test]
async fn personal_libraries_stay_private_without_an_acl_row() {
    let (srv, lt, _dir) = server().await;
    let alice_row = seed(&lt, "personal:alice", "rolematrix 他人库样本").await;
    let bob = id("bob", false);

    let own = srv
        .memory_add(add(None, "rolematrix 本人样本"), bob.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(own.scope, "personal:bob", "缺省仍落本人库");
    assert_denied(
        srv.memory_add(
            add(Some("personal:alice"), "rolematrix 越界样本"),
            bob.clone(),
        )
        .await,
        "写他人个人库",
        "writer",
    );
    let err = srv
        .memory_add(
            add(Some("personal:bob*"), "rolematrix 尾星样本"),
            bob.clone(),
        )
        .await
        .err()
        .expect("尾星存储须拒绝");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("不能以通配值存储"),
        "尾星存储拒绝文案不动：{}",
        err.message
    );
    for bad in ["personal:bo", "personal:bo*", "personal:ale*"] {
        assert_denied(
            srv.memory_search(search(Some(bad)), bob.clone()).await,
            "近名与他人库前缀",
            "reader",
        );
    }
    let star = srv
        .memory_search(search(Some("*")), bob.clone())
        .await
        .err()
        .expect("纯星须拒绝");
    assert!(
        star.message.contains("empty prefix"),
        "纯星沿用查询段的拒绝文案：{}",
        star.message
    );
    let blank = srv
        .memory_search(search(Some("  ")), bob.clone())
        .await
        .err()
        .expect("空白 scope 须拒绝");
    assert!(
        blank.message.contains("must not be empty"),
        "空白 scope 文案：{}",
        blank.message
    );

    // 显式 ACL 行按行上的角色；直连后端的 owner 自查门照旧拦提案
    lt.store
        .set_acl("personal:alice", "bob", Role::Reader)
        .await
        .unwrap();
    assert!(
        srv.memory_get(get(&alice_row.id), bob.clone())
            .await
            .unwrap()
            .0
            .is_some(),
        "有读权的 ACL 行可读他人库"
    );
    assert_denied(
        srv.memory_edit(edit(&alice_row.id), bob.clone()).await,
        "ACL reader 提案他人库",
        "writer",
    );
    lt.store
        .set_acl("personal:alice", "bob", Role::Writer)
        .await
        .unwrap();
    let err = srv
        .memory_edit(edit(&alice_row.id), bob.clone())
        .await
        .err()
        .expect("owner 自查门照旧拦他人个人库的提案");
    assert!(
        err.message.contains("outside operator scope"),
        "owner 自查门文案：{}",
        err.message
    );
}

/// 超管与无身份：scope 原样透传、全库可见、尾星可存（零漂移锚）。
#[tokio::test]
async fn super_and_no_identity_pass_scopes_through_unchanged() {
    let (srv, lt, _dir) = server().await;
    seed(&lt, "personal:alice", "rolematrix 他人库样本").await;
    seed(&lt, "team:eng", "rolematrix 团队库样本").await;
    for who in [id("root", true), IdentityPart(None)] {
        assert_eq!(
            hit_scopes(&srv, who.clone(), None).await,
            ["personal:alice", "team:eng"],
            "全库可见"
        );
        assert_eq!(
            hit_scopes(&srv, who.clone(), Some("personal:alice*")).await,
            ["personal:alice"],
            "尾星原样透传"
        );
        let dto = srv
            .memory_add(add(Some("team:eng*"), "rolematrix 尾星样本"), who.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "team:eng*", "超管与无身份可存尾星");
        let dto = srv
            .memory_add(add(None, "rolematrix 缺省样本"), who.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(
            dto.scope, "personal:default",
            "缺省回填服务端 default_scope"
        );
    }
}

/// 他人个人库上的读权不延伸到会话原文：持有行可读，`lt:t:` 条目折 missing
/// 且不出原文（与 REST 面「指针 owner 必须是请求者」同答）；库主本人照常回溯。
#[tokio::test]
async fn shared_personal_library_does_not_expose_transcripts() {
    let (srv, lt, _dir) = server().await;
    lt.store
        .set_acl("personal:alice", "bob", Role::Reader)
        .await
        .unwrap();
    let content = "alice 的会话原文：密钥轮换定在周四。";
    lt.capture_transcript(&NewTranscript {
        owner: "alice".into(),
        machine: "mac-a".into(),
        project: "lingtai".into(),
        session_id: "s-a".into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted: false,
    })
    .await
    .unwrap();
    let pointer = format!("lt:t:mac-a:s-a:{}", content_hash16(content));
    let alice_mem = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:alice".into(),
            title: None,
            body: "alice 的记忆正文。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![pointer.clone()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let view = || {
        Parameters(SourceViewParams {
            id: alice_mem.id.clone(),
        })
    };

    let r = srv
        .source_view(view(), id("bob", false))
        .await
        .unwrap()
        .0
        .expect("持有行可读");

    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].kind, "transcript");
    assert_eq!(r.sources[0].status, "missing", "他人的原文折 missing");
    assert!(r.sources[0].content.is_none(), "不出原文");
    assert_eq!(r.sources[0].note.as_deref(), Some(NOTE_ENDPOINT_404));

    let r = srv
        .source_view(view(), id("alice", false))
        .await
        .unwrap()
        .0
        .expect("库主本人可读");
    assert_eq!(r.sources[0].status, "exact", "库主本人照常回溯");
    assert_eq!(r.sources[0].content.as_deref(), Some(content));
}

/// 本人库上有显式降权行时，`memory_add` 没传 scope 也被拒：回填的本人库
/// 同样过写权门（与 REST 面对生效 scope 判 Writer 一致）。
#[tokio::test]
async fn demoted_own_library_blocks_implicit_add() {
    let (srv, lt, _dir) = server().await;
    lt.store
        .set_acl("personal:bob", "bob", Role::Reader)
        .await
        .unwrap();
    assert_denied(
        srv.memory_add(add(None, "降权样本"), id("bob", false))
            .await,
        "本人库降权后的缺省写入",
        "writer",
    );
    // 读面不受影响：本人库照常可检索
    seed(&lt, "personal:bob", "demote rolematrix 本人库样本").await;
    assert_eq!(
        hit_scopes(&srv, id("bob", false), Some("personal:bob")).await,
        ["personal:bob"]
    );
}

/// 尾星前缀扫描只回行级可见的行：`personal:bob*` 带不回近名他人库的行。
#[tokio::test]
async fn tail_star_prefix_stops_at_invisible_rows() {
    let (srv, lt, _dir) = server().await;
    seed(&lt, "personal:bob", "nearmiss rolematrix 本人库样本").await;
    seed(
        &lt,
        "personal:bob:proj",
        "nearmiss rolematrix 本人项目库样本",
    )
    .await;
    seed(&lt, "personal:bob2", "nearmiss rolematrix 近名他人库样本").await;
    assert_eq!(
        hit_scopes(&srv, id("bob", false), Some("personal:bob*")).await,
        ["personal:bob", "personal:bob:proj"]
    );
}

/// 成员按成员角色、团队子树继承：writer 成员能写团队库与子 scope，reader
/// 成员只读，admin 成员可确认团队库的提醒。
#[tokio::test]
async fn team_members_act_by_member_role_across_subtree() {
    let (srv, lt, _dir) = server().await;
    for (user, role) in [
        ("wanda", Role::Writer),
        ("rita", Role::Reader),
        ("omar", Role::Admin),
    ] {
        lt.store
            .upsert_team_member("team:eng", user, role)
            .await
            .unwrap();
    }
    // writer 成员：团队库与子 scope 都能写
    for scope in ["team:eng", "team:eng:sub"] {
        let dto = srv
            .memory_add(add(Some(scope), "成员写入样本"), id("wanda", false))
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, scope);
    }
    // reader 成员：团队库与子 scope 的 active 行可检索（新写入的行是 pending、
    // 不可检索，另播两条 active 行作检索样本；团队库是内部档位，已认证用户
    // 都可读——读臂只作正向对照，判别成员角色的是写臂与 ack 臂），写不进
    seed(&lt, "team:eng", "成员检索样本 rolematrix 团队库").await;
    seed(&lt, "team:eng:sub", "成员检索样本 rolematrix 子 scope").await;
    assert_eq!(
        hit_scopes(&srv, id("rita", false), Some("team:eng*")).await,
        ["team:eng", "team:eng:sub"],
        "团队库与子 scope 的 active 行可检索"
    );
    assert_denied(
        srv.memory_add(add(Some("team:eng:sub"), "只读成员写入"), id("rita", false))
            .await,
        "reader 成员写团队子 scope",
        "writer",
    );
    // admin 成员：确认团队库的已触发提醒
    let due = seed_due_fired(&lt, "team:eng:sub", "成员角色的到期事项正文。").await;
    assert_eq!(
        srv.reminder_ack(ack(&due.id), id("omar", false))
            .await
            .unwrap()
            .0
            .acked,
        1
    );
}

/// 行的最近访问时刻（静默读，自身不触 recency）。
async fn last_accessed(lt: &Lingtai, id: &str) -> Option<String> {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at
}

/// `memory_get` 先判权后响读：普通用户读他人行被拒且不触该行 recency；读本人行
/// 照常返回并触（有读权的取行算一次访问）；超管读他人行照常并触（现状）；不在场
/// 回 null。
#[tokio::test]
async fn memory_get_authorizes_before_touching_recency() {
    let (srv, lt, _dir) = server().await;
    let bob = id("bob", false);
    let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。").await;
    let bob_mem = seed(&lt, "personal:bob", "bob 自己的记忆原文。").await;
    assert_eq!(
        last_accessed(&lt, &alice_mem.id).await,
        None,
        "夹具自证：起初未触 recency"
    );

    // 他人行：拒绝，且不触
    assert_denied(
        srv.memory_get(get(&alice_mem.id), bob.clone()).await,
        "读他人行",
        "reader",
    );
    assert_eq!(
        last_accessed(&lt, &alice_mem.id).await,
        None,
        "被拒的取行不触该行 last_accessed_at"
    );

    // 本人行：照常返回，触
    let got = srv
        .memory_get(get(&bob_mem.id), bob)
        .await
        .unwrap()
        .0
        .unwrap();
    assert_eq!(got.memory.id, bob_mem.id);
    assert!(
        last_accessed(&lt, &bob_mem.id).await.is_some(),
        "有读权的取行触 recency"
    );

    // 超管：现状自由，响读并触
    let root = id("root", true);
    let got = srv
        .memory_get(get(&alice_mem.id), root)
        .await
        .unwrap()
        .0
        .unwrap();
    assert_eq!(got.memory.id, alice_mem.id);
    assert!(
        last_accessed(&lt, &alice_mem.id).await.is_some(),
        "超管响读触 recency（现状）"
    );

    // 不在场：null
    let got = srv
        .memory_get(get("01NOSUCHMEMORY00000000"), id("bob", false))
        .await
        .unwrap()
        .0;
    assert!(got.is_none(), "不在场 → null");
}

/// 持有行预检先判权后取行：普通用户对他人行调 `memory_edit` / `memory_deprecate` /
/// `reminder_ack` / `source_view` 一律被拒。且不触该行 recency；对本人行——提案照常
/// 落、目标行触一次（有写权的编辑是对目标的一次访问，行为不变），`reminder_ack`
/// 不触（与 REST ack 同口径）。
#[tokio::test]
async fn holding_row_precheck_authorizes_before_touching_recency() {
    let (srv, lt, _dir) = server().await;
    let bob = id("bob", false);
    let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。").await;
    assert_denied(
        srv.memory_edit(edit(&alice_mem.id), bob.clone()).await,
        "改他人行",
        "writer",
    );
    assert_denied(
        srv.memory_deprecate(deprecate(&alice_mem.id), bob.clone())
            .await,
        "废弃他人行",
        "writer",
    );
    assert_denied(
        srv.reminder_ack(ack(&alice_mem.id), bob.clone()).await,
        "确认他人提醒",
        "admin",
    );
    assert_denied(
        srv.source_view(
            Parameters(SourceViewParams {
                id: alice_mem.id.clone(),
            }),
            bob.clone(),
        )
        .await,
        "回溯他人行",
        "reader",
    );
    assert_eq!(
        last_accessed(&lt, &alice_mem.id).await,
        None,
        "四个工具被拒后持有行仍未触 last_accessed_at"
    );

    // 本人行：提案照常落（pending 提案行），目标行触一次
    let bob_mem = seed(&lt, "personal:bob", "bob 自己的记忆原文。").await;
    let prop = srv
        .memory_edit(edit(&bob_mem.id), bob.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(prop.status, "pending", "本人行提案照常落");
    assert!(
        last_accessed(&lt, &bob_mem.id).await.is_some(),
        "有写权的提案请求触目标行一次（行为不变）"
    );

    // 本人已触发的提醒行：ack 照常，目标行不触
    let due = seed_due_fired(&lt, "personal:bob", "bob 的一条到期提醒。").await;
    let acked = srv.reminder_ack(ack(&due.id), bob).await.unwrap().0;
    assert_eq!(acked.acked, 1, "ack 照常");
    assert_eq!(
        last_accessed(&lt, &due.id).await,
        None,
        "reminder_ack 不触目标行（与 REST ack 同口径）"
    );
}

/// `source_view` 放行后的下钻响读只承担副作用：读失败降级 warn、不炸调用，也不
/// 拖累其余行——后端对第一个被指向行答 500、第二个答 200 时，两行各读到一次。
#[tokio::test]
async fn source_view_pointee_touch_failure_degrades_to_warn() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01POISONED0000000000000"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .expect(1)
        .mount(&server)
        .await;
    // 排在读失败那行之后的被指向行照常读到（失败即中止的写法会让这条期望落空）
    Mock::given(method("GET"))
        .and(path("/api/memories/01HEALTHY00000000000000"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "01HEALTHY00000000000000",
            "type": "episodic",
            "scope": "personal:default",
            "body": "下钻目标行",
            "confidence": 0.5,
            "status": "active",
            "tags": [],
            "sources": [],
            "modified_at": "2026-11-15T08:00:00Z",
        })))
        .expect(1)
        .mount(&server)
        .await;
    let srv = MemServer::new(
        Arc::new(RestBackend {
            base: reqwest::Url::parse(&server.uri()).unwrap(),
            auth_token: None,
            timeout: None,
        }),
        "personal:default",
    );
    srv.touch_pointees(&[
        "01POISONED0000000000000".to_string(),
        "01HEALTHY00000000000000".to_string(),
    ])
    .await;
    server.verify().await;
}
