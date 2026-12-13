//! M51 门面提案族（spec 2026-11-26 §3）：propose 审计事件 / set_status
//! 批准分支路由三态 / 驳回零副作用 / edit apply 触发重嵌不炸。
use lingtai_memory::Lingtai;
use lingtai_types::model::*;

// ---- 夹具（tests/handoffs.rs 的 Lingtai::open 临时目录形态） ----

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn lt(dir: &tempfile::TempDir) -> Lingtai {
    Lingtai::open(dir.path()).unwrap()
}

async fn active(lt: &Lingtai, scope: &str) -> Memory {
    lt.add(NewMemory {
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
        occurred_at: None,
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

fn default_episodic(scope: &str) -> NewMemory {
    NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.into(),
        title: None,
        body: "普通待审行正文十个汉字哦".into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    }
}

/// propose_edit/propose_deprecate 审计事件落库（四 kind 之二）与提案行返回。
#[tokio::test]
async fn propose_writes_audit_events() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let p = lt
        .propose_edit(
            &t.id,
            &patch("门面提案正文十个汉字哦"),
            "agent",
            "edit proposal via MCP",
        )
        .await
        .unwrap();
    lt.propose_deprecate(&t.id, "门面废弃理由也够长", "agent")
        .await
        .unwrap_err(); // 单开互斥（edit 先占）
    lt.set_status(&p.id, MemoryStatus::Archived, "human:r", "驳回")
        .await
        .unwrap();
    let p2 = lt
        .propose_deprecate(&t.id, "门面废弃理由也够长", "agent")
        .await
        .unwrap();
    let ev = lt.store.list_recent_events(50).await.unwrap();
    let kinds: Vec<&str> = ev.iter().map(|e| e.1.as_str()).collect();
    assert!(kinds.contains(&"memory.edit_proposed"));
    assert!(kinds.contains(&"memory.deprecate_proposed"));
    let _ = p2;
}

/// set_status 批准分支：提案×active → apply 生效（返回目标行）+ applied
/// 事件；普通 pending 行×active 走既有路径零漂移；提案×archived（驳回）
/// 走既有路径目标不动。
#[tokio::test]
async fn set_status_routes_proposal_approval() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let p = lt
        .propose_edit(&t.id, &patch("批准后生效的提案十个字"), "agent", "via MCP")
        .await
        .unwrap();
    let returned = lt
        .set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准")
        .await
        .unwrap();
    assert_eq!(returned.id, t.id, "apply 返回目标行");
    assert_eq!(returned.body, "批准后生效的提案十个字");
    assert_eq!(
        lt.store
            .get_memory_quiet(&p.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived
    );
    let ev = lt.store.list_recent_events(50).await.unwrap();
    assert!(ev.iter().any(|e| e.1 == "memory.edit_applied"));
    // 普通 pending 行批准零漂移（不误入 apply 分支）
    let plain = lt
        .add(NewMemory {
            status: MemoryStatus::Pending,
            ..default_episodic("personal:u1")
        })
        .await
        .unwrap();
    let ok = lt
        .set_status(&plain.id, MemoryStatus::Active, "human:r", "ui: 批准")
        .await
        .unwrap();
    assert_eq!(ok.id, plain.id, "普通行原行激活");
    // 驳回零特判
    let p2 = lt
        .propose_edit(&t.id, &patch("驳回路径提案十个汉字哦"), "agent", "via MCP")
        .await
        .unwrap();
    lt.set_status(&p2.id, MemoryStatus::Archived, "human:r", "ui: 驳回")
        .await
        .unwrap();
    assert_eq!(
        lt.store
            .get_memory_quiet(&t.id)
            .await
            .unwrap()
            .unwrap()
            .body,
        "批准后生效的提案十个字"
    );
}
