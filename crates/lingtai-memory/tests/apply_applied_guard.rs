//! 批准面的「已应用」守卫（规格 2026-12-23-apply-applied-guard §二）经门面：链上有应用快照、
//! 状态列却回到 pending 的提案行再被批准 → IllegalTransition，行 / 链 / 目标不动、不落
//! applied 事件；带置顶期望键的知情批准同样被拒。
use lingtai_memory::Lingtai;
use lingtai_types::model::*;

/// 守卫的文案标记；回滚守卫那条文案的标记——两条不得混用。
const REAPPLY_MARK: &str = "cannot be applied again";
const ROLLBACK_MARK: &str = "cannot be rolled back";

fn lt(dir: &tempfile::TempDir) -> Lingtai {
    Lingtai::open(dir.path()).unwrap()
}

async fn active(lt: &Lingtai) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:u1".into(),
        title: None,
        body: "原始正文至少十个字符以上".into(),
        confidence: 0.5,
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

fn patch(body: &str) -> ProposalPatch {
    ProposalPatch {
        title: None,
        body: Some(body.into()),
        tags: None,
        confidence: None,
    }
}

async fn quiet_row(lt: &Lingtai, id: &str) -> Memory {
    lt.store.get_memory_quiet(id).await.unwrap().unwrap()
}

async fn events(lt: &Lingtai, kind: &str) -> Vec<lingtai_store::backend::Event> {
    lt.store.list_events_by_kind(kind, 10).await.unwrap()
}

/// 直改库把一条归档的提案行翻回 pending——批 N 二十一级落地前经 REST 回到在途的行就是这个
/// 形态（写面上现在没有这条路：回滚守卫拒、通用状态路径拒 `archived → X`）。
fn revive(dir: &tempfile::TempDir, id: &str) {
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let n = conn
        .execute(
            "UPDATE memories SET status = 'pending' WHERE id = ?1",
            rusqlite::params![id],
        )
        .unwrap();
    assert_eq!(n, 1, "夹具：恰翻回一行");
}

/// 复活的 edit 提案再被批准（不带与带置顶期望键）：IllegalTransition，行 / 链 / 目标不动，
/// 不落 applied 事件。
#[tokio::test]
async fn a_revived_applied_proposal_is_not_approved_through_the_facade() {
    let dir = tempfile::tempdir().unwrap();
    let lt = lt(&dir);
    let t = active(&lt).await;
    let p = lt
        .propose_edit(
            &t.id,
            &patch("已应用守卫的提案正文十个汉字哦"),
            "agent",
            "edit proposal via MCP",
        )
        .await
        .unwrap();
    lt.set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准", None)
        .await
        .unwrap();
    let applied = events(&lt, "memory.edit_applied").await.len();
    assert_eq!(applied, 1, "夹具：头一次批准落了一条 applied 事件");
    let target = quiet_row(&lt, &t.id).await;
    let target_vers = lt.versions_of(&t.id).await.unwrap().len();
    revive(&dir, &p.id);
    let row = quiet_row(&lt, &p.id).await;
    assert_eq!(row.status, MemoryStatus::Pending, "夹具：提案行回到在途");

    let err = lt
        .set_status(&p.id, MemoryStatus::Active, "human:bob", "ui: 批准", None)
        .await
        .expect_err("复活到在途的提案再批准应被拒");
    assert!(
        matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::IllegalTransition(_))
        ),
        "IllegalTransition：{err:#}"
    );
    assert!(
        err.to_string().contains(REAPPLY_MARK) && !err.to_string().contains(ROLLBACK_MARK),
        "是已应用守卫的文案：{err:#}"
    );
    let err = lt
        .set_status_with_expectation(
            &p.id,
            MemoryStatus::Active,
            "human:bob",
            "ui: 批准",
            None,
            Some(false),
            None,
        )
        .await
        .expect_err("带置顶期望键的批准同样被拒");
    assert!(
        err.to_string().contains(REAPPLY_MARK),
        "带期望键也是守卫的文案：{err:#}"
    );
    assert_eq!(quiet_row(&lt, &p.id).await, row, "提案行不动");
    assert_eq!(lt.versions_of(&p.id).await.unwrap().len(), 1, "提案链不动");
    assert_eq!(quiet_row(&lt, &t.id).await, target, "目标行不动");
    assert_eq!(
        lt.versions_of(&t.id).await.unwrap().len(),
        target_vers,
        "目标链不动"
    );
    assert_eq!(
        events(&lt, "memory.edit_applied").await.len(),
        applied,
        "被拒的批准不落 applied 事件"
    );
}

/// 下线提案同理。
#[tokio::test]
async fn a_revived_applied_deprecation_is_not_approved_through_the_facade() {
    let dir = tempfile::tempdir().unwrap();
    let lt = lt(&dir);
    let t = active(&lt).await;
    let p = lt
        .propose_deprecate(&t.id, "已应用守卫的下线提案理由", "agent")
        .await
        .unwrap();
    lt.set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准", None)
        .await
        .unwrap();
    let applied = events(&lt, "memory.deprecate_applied").await.len();
    let target = quiet_row(&lt, &t.id).await;
    assert_eq!(
        target.status,
        MemoryStatus::Conflict,
        "夹具：目标已置 conflict"
    );
    revive(&dir, &p.id);

    let err = lt
        .set_status(&p.id, MemoryStatus::Active, "human:bob", "ui: 批准", None)
        .await
        .expect_err("复活到在途的下线提案再批准应被拒");
    assert!(
        err.to_string().contains(REAPPLY_MARK),
        "是已应用守卫的文案：{err:#}"
    );
    assert_eq!(quiet_row(&lt, &t.id).await, target, "目标行不动");
    assert_eq!(
        events(&lt, "memory.deprecate_applied").await.len(),
        applied,
        "被拒的批准不落 applied 事件"
    );
}
