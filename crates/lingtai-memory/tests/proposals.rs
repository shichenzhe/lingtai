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
        pinned: None,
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

// ---- 提案自动审（个人域 × 自动审策略）：propose_*_reviewed 判定矩阵 ----

use lingtai_memory::proposal_review::{ProposalReviewVerdict, verdict};
use lingtai_memory::{ProposalGate, ProposalJudge, ProposalJudgeInput};

struct FixedJudge(f64);

#[async_trait::async_trait]
impl ProposalJudge for FixedJudge {
    async fn judge(&self, _input: &ProposalJudgeInput<'_>) -> anyhow::Result<f64> {
        Ok(self.0)
    }
}

struct FailingJudge;

#[async_trait::async_trait]
impl ProposalJudge for FailingJudge {
    async fn judge(&self, _input: &ProposalJudgeInput<'_>) -> anyhow::Result<f64> {
        anyhow::bail!("judge unavailable")
    }
}

/// 告警捕获缓冲（mcp / serve 测试同款 fmt writer）。
#[derive(Clone, Default)]
struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

fn review_policy(min: f64) -> lingtai_memory::AutoReviewPolicy {
    lingtai_memory::AutoReviewPolicy {
        min_confidence: min,
        conflict_floor: None,
    }
}

fn review_gate(min: f64, score: f64) -> Option<ProposalGate> {
    Some(ProposalGate {
        policy: review_policy(min),
        judge: Some(std::sync::Arc::new(FixedJudge(score))),
    })
}

async fn active_of(lt: &Lingtai, type_: MemoryType, scope: &str) -> Memory {
    lt.add(NewMemory {
        type_,
        scope: scope.into(),
        title: None,
        body: "提案自动审的目标行正文，长度足够通过校验".into(),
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

async fn events(lt: &Lingtai, kind: &str) -> Vec<(String, serde_json::Value)> {
    lt.store
        .list_events_by_kind(kind, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|e| (e.actor, e.payload))
        .collect()
}

/// 断言「留 pending」：返回的是提案行、目标行零改动、无 applied 事件。
async fn assert_pending(lt: &Lingtai, out: &Memory, target: &Memory, prefix: &str) {
    assert_ne!(out.id, target.id, "返回提案行而非目标行");
    assert_eq!(out.status, MemoryStatus::Pending);
    assert_eq!(
        out.sources,
        vec![format!("{prefix}{}", target.id)],
        "提案经指针锚定目标行"
    );
    let fresh = lt.get(&target.id).await.unwrap().unwrap();
    assert_eq!(fresh.status, MemoryStatus::Active, "目标行不动");
    assert_eq!(fresh.body, target.body, "目标正文不动");
    assert!(events(lt, "memory.edit_applied").await.is_empty());
    assert!(events(lt, "memory.deprecate_applied").await.is_empty());
}

#[test]
fn review_verdict_matrix() {
    let p = review_policy(0.8);
    assert_eq!(
        verdict(ProposalKind::Edit, &p, Some(0.8)),
        ProposalReviewVerdict::Apply("auto:confidence>=0.8".into())
    );
    assert_eq!(
        verdict(ProposalKind::Edit, &p, Some(0.79)),
        ProposalReviewVerdict::KeepPending
    );
    assert_eq!(
        verdict(ProposalKind::Edit, &p, None),
        ProposalReviewVerdict::KeepPending,
        "判定失败留 pending"
    );
    assert_eq!(
        verdict(ProposalKind::Deprecate, &p, None),
        ProposalReviewVerdict::Apply("auto:deprecate".into())
    );
}

#[tokio::test]
async fn reviewed_edit_auto_applies_in_personal_scope_above_threshold() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;

    let out = lt
        .propose_edit_reviewed(
            &t.id,
            &patch("修正后的记忆正文：发布前统一跑全量门再合并"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();

    assert_eq!(out.id, t.id, "自动应用返回目标行");
    assert_eq!(out.status, MemoryStatus::Active);
    assert_eq!(out.body, "修正后的记忆正文：发布前统一跑全量门再合并");
    let vs = lt.versions_of(&t.id).await.unwrap();
    assert_eq!(vs.last().unwrap().1, "auto", "版本链 actor=auto（可回滚）");

    let proposed = events(&lt, "memory.edit_proposed").await;
    assert_eq!(proposed.len(), 1);
    assert_eq!(proposed[0].0, "human:hjx", "提案事件记提出者");
    let applied = events(&lt, "memory.edit_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].0, "auto", "应用事件 actor=auto");
    assert_eq!(applied[0].1["target_id"], t.id);
    let proposal = lt
        .get(applied[0].1["proposal_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proposal.status, MemoryStatus::Archived, "提案行归档");
}

#[tokio::test]
async fn reviewed_edit_stays_pending_below_threshold() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.8, 0.3));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;

    let out = lt
        .propose_edit_reviewed(
            &t.id,
            &patch("低置信的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();

    assert_pending(&lt, &out, &t, "lt:edit:").await;
    assert_eq!(events(&lt, "memory.edit_proposed").await.len(), 1);
}

#[tokio::test]
async fn reviewed_edit_stays_pending_when_judge_fails() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(Some(ProposalGate {
        policy: review_policy(0.5),
        judge: Some(std::sync::Arc::new(FailingJudge)),
    }));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;

    // 告警捕获：线程局部默认 subscriber（直调在本线程 poll，warn 必经
    // 捕获面；不装全局，免全套件并行串扰）
    let buf = LogBuf::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::dispatcher::set_default(&tracing::Dispatch::new(sub));
    let out = lt
        .propose_edit_reviewed(
            &t.id,
            &patch("判定器失败的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();

    assert_pending(&lt, &out, &t, "lt:edit:").await;
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("proposal judge failed"),
        "判定失败留 warn 痕迹（与低置信留审可区分）：{log}"
    );
}

#[tokio::test]
async fn reviewed_edit_stays_pending_outside_personal_scope_and_for_procedural() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.5, 0.99));
    let team = active_of(&lt, MemoryType::Semantic, "team:eng").await;
    let proc = active_of(&lt, MemoryType::Procedural, "personal:hjx").await;

    let out = lt
        .propose_edit_reviewed(
            &team.id,
            &patch("团队库的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt, &out, &team, "lt:edit:").await;

    let out = lt
        .propose_edit_reviewed(
            &proc.id,
            &patch("流程记忆的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt, &out, &proc, "lt:edit:").await;
}

#[tokio::test]
async fn reviewed_edit_without_gate_or_without_judge() {
    // 未装 gate：恒 pending（既有装配零漂移）
    let dir = tempdir();
    let lt1 = lt(&dir);
    let t = active_of(&lt1, MemoryType::Semantic, "personal:hjx").await;
    let out = lt1
        .propose_edit_reviewed(
            &t.id,
            &patch("未装自动审的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt1, &out, &t, "lt:edit:").await;

    // 装了 gate 但无判定器：取缺省分 0.5——阈值 0.5 达标应用、阈值 0.8 不达标
    //（两场景各自独立实例：达标场景会落 applied 事件，同实例会污染
    // pending 场景的「无 applied 事件」断言）
    let dir2 = tempdir();
    let lt2 = lt(&dir2);
    lt2.set_proposal_gate(Some(ProposalGate {
        policy: review_policy(0.5),
        judge: None,
    }));
    let t2 = active_of(&lt2, MemoryType::Semantic, "personal:hjx").await;
    let out = lt2
        .propose_edit_reviewed(
            &t2.id,
            &patch("无判定器缺省分的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();
    assert_eq!(
        (out.id.clone(), out.status.clone()),
        (t2.id.clone(), MemoryStatus::Active)
    );

    let dir3 = tempdir();
    let lt3 = lt(&dir3);
    lt3.set_proposal_gate(Some(ProposalGate {
        policy: review_policy(0.8),
        judge: None,
    }));
    let t3 = active_of(&lt3, MemoryType::Semantic, "personal:hjx").await;
    let out = lt3
        .propose_edit_reviewed(
            &t3.id,
            &patch("无判定器不过阈值的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt3, &out, &t3, "lt:edit:").await;

    // 清空 gate 回到恒 pending（lt3 此前装着不过阈值的 gate）
    lt3.set_proposal_gate(None);
    let t4 = active_of(&lt3, MemoryType::Semantic, "personal:hjx").await;
    let out = lt3
        .propose_edit_reviewed(
            &t4.id,
            &patch("清空自动审后的修正正文，长度足够通过校验"),
            "a",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt3, &out, &t4, "lt:edit:").await;
}

#[tokio::test]
async fn reviewed_deprecate_auto_applies_in_personal_scope() {
    let dir = tempdir();
    let lt = lt(&dir);
    // deprecate 不看判定分：判定器恒失败也照常应用
    lt.set_proposal_gate(Some(ProposalGate {
        policy: review_policy(0.8),
        judge: Some(std::sync::Arc::new(FailingJudge)),
    }));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;

    let out = lt
        .propose_deprecate_reviewed(&t.id, "已被新结论取代，长度足够通过校验", "human:hjx")
        .await
        .unwrap();

    assert_eq!(out.id, t.id, "自动应用返回目标行");
    assert_eq!(out.status, MemoryStatus::Conflict);
    let proposed = events(&lt, "memory.deprecate_proposed").await;
    assert_eq!(proposed.len(), 1);
    assert_eq!(proposed[0].0, "human:hjx");
    let applied = events(&lt, "memory.deprecate_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].0, "auto");
    assert_eq!(applied[0].1["target_id"], t.id);
}

#[tokio::test]
async fn reviewed_deprecate_stays_pending_outside_personal_scope_and_for_procedural() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.5, 0.99));
    let team = active_of(&lt, MemoryType::Semantic, "team:eng").await;
    let proc = active_of(&lt, MemoryType::Procedural, "personal:hjx").await;

    let out = lt
        .propose_deprecate_reviewed(&team.id, "团队库的弃用理由，长度足够通过校验", "a")
        .await
        .unwrap();
    assert_pending(&lt, &out, &team, "lt:deprecate:").await;

    let out = lt
        .propose_deprecate_reviewed(&proc.id, "流程记忆的弃用理由，长度足够通过校验", "a")
        .await
        .unwrap();
    assert_pending(&lt, &out, &proc, "lt:deprecate:").await;
}

// ---- 双后端矩阵：同一组场景在 sqlite 与 PG 上逐后端等价 ----

use lingtai_store::test_support::harness;

/// 提案自动审决策矩阵按后端参数化（`LINGTAI_TEST_PG_DSN` 未设时只跑
/// sqlite）。留 pending 的场景先跑——`assert_pending` 断言的是全库无
/// applied 事件；应用的场景后跑。
#[tokio::test]
async fn reviewed_proposals_matrix_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        eprintln!("reviewed proposals matrix on backend {name}");
        let dir = tempdir();
        let lt = Lingtai::open_with_backend(dir.path(), std::sync::Arc::clone(b))
            .await
            .unwrap();
        let failing_gate = |min: f64| {
            Some(ProposalGate {
                policy: review_policy(min),
                judge: Some(std::sync::Arc::new(FailingJudge)),
            })
        };

        // —— 留 pending 的场景（先跑）——
        lt.set_proposal_gate(None);
        let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
        let out = lt
            .propose_edit_reviewed(
                &t.id,
                &patch("矩阵：未装自动审的修正正文，长度足够"),
                "a",
                "t",
            )
            .await
            .unwrap();
        assert_pending(&lt, &out, &t, "lt:edit:").await;

        lt.set_proposal_gate(Some(ProposalGate {
            policy: review_policy(0.8),
            judge: None,
        }));
        let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
        let out = lt
            .propose_edit_reviewed(
                &t.id,
                &patch("矩阵：无判定器取缺省分的修正正文，长度足够"),
                "a",
                "t",
            )
            .await
            .unwrap();
        assert_pending(&lt, &out, &t, "lt:edit:").await;

        lt.set_proposal_gate(review_gate(0.8, 0.3));
        let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
        let out = lt
            .propose_edit_reviewed(
                &t.id,
                &patch("矩阵：低于阈值的修正正文，长度足够"),
                "a",
                "t",
            )
            .await
            .unwrap();
        assert_pending(&lt, &out, &t, "lt:edit:").await;

        lt.set_proposal_gate(failing_gate(0.5));
        let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
        let out = lt
            .propose_edit_reviewed(
                &t.id,
                &patch("矩阵：判定失败的修正正文，长度足够"),
                "a",
                "t",
            )
            .await
            .unwrap();
        assert_pending(&lt, &out, &t, "lt:edit:").await;

        // 域外：team / project / procedural——判定分再高也留 pending，deprecate 同
        lt.set_proposal_gate(review_gate(0.5, 0.99));
        for scope in ["team:eng", "project:demo"] {
            let t = active_of(&lt, MemoryType::Semantic, scope).await;
            let out = lt
                .propose_edit_reviewed(&t.id, &patch("矩阵：域外库的修正正文，长度足够"), "a", "t")
                .await
                .unwrap();
            assert_pending(&lt, &out, &t, "lt:edit:").await;
            let t = active_of(&lt, MemoryType::Semantic, scope).await;
            let out = lt
                .propose_deprecate_reviewed(&t.id, "矩阵：域外库的弃用理由，长度足够", "a")
                .await
                .unwrap();
            assert_pending(&lt, &out, &t, "lt:deprecate:").await;
        }
        let t = active_of(&lt, MemoryType::Procedural, "personal:hjx").await;
        let out = lt
            .propose_edit_reviewed(
                &t.id,
                &patch("矩阵：流程记忆的修正正文，长度足够"),
                "a",
                "t",
            )
            .await
            .unwrap();
        assert_pending(&lt, &out, &t, "lt:edit:").await;
        let t = active_of(&lt, MemoryType::Procedural, "personal:hjx").await;
        let out = lt
            .propose_deprecate_reviewed(&t.id, "矩阵：流程记忆的弃用理由，长度足够", "a")
            .await
            .unwrap();
        assert_pending(&lt, &out, &t, "lt:deprecate:").await;

        // —— 应用的场景（后跑）——
        lt.set_proposal_gate(review_gate(0.8, 0.9));
        let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
        let out = lt
            .propose_edit_reviewed(
                &t.id,
                &patch("矩阵：达标应用的修正正文，长度足够"),
                "human:hjx",
                "t",
            )
            .await
            .unwrap();
        assert_eq!(out.id, t.id, "{name}：edit 自动应用返回目标行");
        assert_eq!(out.status, MemoryStatus::Active, "{name}");
        assert_eq!(out.body, "矩阵：达标应用的修正正文，长度足够", "{name}");
        let applied = events(&lt, "memory.edit_applied").await;
        assert_eq!(applied.len(), 1, "{name}");
        assert_eq!(applied[0].0, "auto", "{name}：应用事件 actor=auto");
        assert_eq!(applied[0].1["target_id"], t.id, "{name}");
        assert!(
            events(&lt, "memory.edit_proposed")
                .await
                .iter()
                .any(|(actor, payload)| actor == "human:hjx" && payload["target_id"] == t.id),
            "{name}：提案事件记提出者"
        );
        assert_eq!(
            lt.versions_of(&t.id).await.unwrap().last().unwrap().1,
            "auto",
            "{name}：版本链 actor=auto"
        );

        // deprecate 不看判定分：判定器恒失败也照常应用
        lt.set_proposal_gate(failing_gate(0.8));
        let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
        let out = lt
            .propose_deprecate_reviewed(
                &t.id,
                "矩阵：被新结论取代的弃用理由，长度足够",
                "human:hjx",
            )
            .await
            .unwrap();
        assert_eq!(out.id, t.id, "{name}：deprecate 自动应用返回目标行");
        assert_eq!(out.status, MemoryStatus::Conflict, "{name}");
        let applied = events(&lt, "memory.deprecate_applied").await;
        assert_eq!(applied.len(), 1, "{name}");
        assert_eq!(applied[0].0, "auto", "{name}：应用事件 actor=auto");
    }
}

/// 把一条已有记忆重建成「只把置顶位置真」的待写入形态（`pin` 与判定器
/// 桩共用）。
fn pinned_new(m: &Memory) -> NewMemory {
    NewMemory {
        type_: m.type_.clone(),
        scope: m.scope.clone(),
        title: m.title.clone(),
        body: m.body.clone(),
        confidence: m.confidence,
        status: m.status.clone(),
        tags: m.tags.clone(),
        sources: m.sources.clone(),
        expires_at: m.expires_at.clone(),
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
        occurred_at: Some(m.occurred_at.clone()),
        pinned: Some(true),
    }
}

/// 把一条已有记忆置顶：照旧行重建待写入形态，只把置顶位置真。
async fn pin(lt: &Lingtai, m: &Memory) {
    lt.update(&m.id, &pinned_new(m), "human:hjx", "pin")
        .await
        .unwrap();
}

/// 置顶行不进自动审域：个人库里过阈值的 edit 提案也留 pending，目标原样。
#[tokio::test]
async fn reviewed_edit_on_pinned_target_stays_pending() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    pin(&lt, &t).await;
    let out = lt
        .propose_edit_reviewed(
            &t.id,
            &patch("修正后的记忆正文：发布前统一跑全量门再合并"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt, &out, &t, "lt:edit:").await;
    let fresh = lt.get(&t.id).await.unwrap().unwrap();
    assert!(fresh.pinned, "提案留 pending，置顶位不动");
}

/// 同上，deprecate 提案：置顶目标留 pending，不被自动置 conflict。
#[tokio::test]
async fn reviewed_deprecate_on_pinned_target_stays_pending() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    pin(&lt, &t).await;
    let out = lt
        .propose_deprecate_reviewed(&t.id, "已被新结论取代，长度足够通过校验", "human:hjx")
        .await
        .unwrap();
    assert_pending(&lt, &out, &t, "lt:deprecate:").await;
}

/// applied 事件带「目标当时已置顶」位：置顶目标上的提案只有人工批准才会
/// 应用（自动审的置顶门），事件上 `target_pinned: true` 即越过置顶保护的
/// 留痕；两类提案同形。
#[tokio::test]
async fn applied_events_carry_target_pinned() {
    let dir = tempdir();
    let lt = lt(&dir);

    // 置顶目标上的 edit 提案：人工批准 → edit_applied 带 true
    let pinned_t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    pin(&lt, &pinned_t).await;
    let p = lt
        .propose_edit(
            &pinned_t.id,
            &patch("置顶目标的人工批准改写正文十个字"),
            "agent",
            "via MCP",
        )
        .await
        .unwrap();
    let out = lt
        .set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准")
        .await
        .unwrap();
    assert_eq!(out.id, pinned_t.id, "apply 返回目标行");
    assert!(out.pinned, "应用不动置顶位");
    let applied = events(&lt, "memory.edit_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].1["target_pinned"], true, "置顶目标 → true");

    // 未置顶目标上的 deprecate 提案：人工批准 → deprecate_applied 带 false
    let plain_t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    let p = lt
        .propose_deprecate(&plain_t.id, "已被新结论取代，长度足够通过校验", "agent")
        .await
        .unwrap();
    let out = lt
        .set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准")
        .await
        .unwrap();
    assert_eq!(out.status, MemoryStatus::Conflict, "deprecate apply 置冲突");
    let applied = events(&lt, "memory.deprecate_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].1["target_pinned"], false, "未置顶目标 → false");
}

/// 判定器调用期间把目标置顶的桩：重演「域门槛已过 → 判定器在途 → 目标
/// 被人工置顶」的窄窗口；判定给过阈值的分。
struct PinningJudge {
    store: std::sync::Arc<dyn lingtai_store::backend::StoreBackend>,
    target_id: String,
}

#[async_trait::async_trait]
impl ProposalJudge for PinningJudge {
    async fn judge(&self, _input: &ProposalJudgeInput<'_>) -> anyhow::Result<f64> {
        let fresh = self
            .store
            .get_memory_quiet(&self.target_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("pinning judge: target row gone"))?;
        self.store
            .update_memory(&self.target_id, &pinned_new(&fresh), "human:hjx", "pin")
            .await?;
        Ok(0.9)
    }
}

/// 自动审的窄窗口：域门槛在判定前判过（目标当时未置顶）、判定过阈值，
/// 但判定器调用期间目标被人工置顶——应用带「期望目标未置顶」的前置
/// 条件 → 拒并留 pending（目标不被自动改写、无 applied 事件）。
#[tokio::test]
async fn reviewed_edit_stays_pending_when_target_pinned_during_judge() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    lt.set_proposal_gate(Some(ProposalGate {
        policy: review_policy(0.8),
        judge: Some(std::sync::Arc::new(PinningJudge {
            store: std::sync::Arc::clone(&lt.store),
            target_id: t.id.clone(),
        })),
    }));
    let out = lt
        .propose_edit_reviewed(
            &t.id,
            &patch("判定期间目标被置顶的提案正文，长度足够通过校验"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt, &out, &t, "lt:edit:").await;
    let fresh = lt.get(&t.id).await.unwrap().unwrap();
    assert!(fresh.pinned, "判定期间的人工置顶生效");

    // 正向对照：同一判定分、目标未被置顶 → 自动应用（留 pending 的因是
    // 窗口内置顶，不是桩或阈值）
    let t2 = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let out = lt
        .propose_edit_reviewed(
            &t2.id,
            &patch("目标未被置顶时自动应用的提案正文，长度足够通过校验"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();
    assert_eq!(out.id, t2.id, "未置顶 → 自动应用，返回目标行");
}

/// 知情确认形态的批准：期望与目标置顶态不符 → `Stale`，提案留 pending、
/// 目标与事件零副作用；相符即应用；期望只对「批准在途提案」有对象——
/// 普通行带期望 → `Invalid`（不静默忽略），行不动。
#[tokio::test]
async fn set_status_with_expectation_guards_target_pinned() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let p = lt
        .propose_edit(
            &t.id,
            &patch("知情确认之后生效的提案十个字"),
            "agent",
            "via REST",
        )
        .await
        .unwrap();

    // 未置顶目标 × 期望已置顶 → Stale，留 pending
    let err = lt
        .set_status_with_expectation(
            &p.id,
            MemoryStatus::Active,
            "human:rev",
            "ui: 批准",
            Some(true),
        )
        .await
        .expect_err("期望不符应拒");
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))),
        "期望不符 → Stale：{err}"
    );
    assert_pending(&lt, &p, &t, "lt:edit:").await;

    // 相符 → 应用（返回目标行），applied 事件恰一条
    let out = lt
        .set_status_with_expectation(
            &p.id,
            MemoryStatus::Active,
            "human:rev",
            "ui: 批准",
            Some(false),
        )
        .await
        .unwrap();
    assert_eq!(out.id, t.id, "相符即应用，返回目标行");
    assert_eq!(out.body, "知情确认之后生效的提案十个字");
    assert_eq!(events(&lt, "memory.edit_applied").await.len(), 1);

    // 期望只对批准在途提案有对象：普通行带期望 → Invalid、行不动
    let plain = lt
        .add(NewMemory {
            status: MemoryStatus::Pending,
            ..default_episodic("personal:u1")
        })
        .await
        .unwrap();
    let err = lt
        .set_status_with_expectation(
            &plain.id,
            MemoryStatus::Active,
            "human:r",
            "ui: 批准",
            Some(false),
        )
        .await
        .expect_err("普通行带期望应拒");
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "普通行带期望 → Invalid：{err}"
    );
    assert_eq!(
        lt.get(&plain.id).await.unwrap().unwrap().status,
        MemoryStatus::Pending,
        "普通行不动"
    );
}

/// 写面自带的提案指针行不进用户写入面自动审：提案的自动应用只有自动审
/// 一条路（带判定器与置顶前置条件）——置信度达标也留 pending、目标不动。
#[tokio::test]
async fn reviewed_add_with_proposal_pointer_stays_pending() {
    let dir = tempdir();
    let lt = lt(&dir);
    let policy = review_policy(0.5);
    let t = active(&lt, "personal:u1").await;
    let out = lt
        .add_reviewed(
            NewMemory {
                sources: vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
                ..default_episodic("personal:u1")
            },
            Some(&policy),
        )
        .await
        .unwrap();
    assert_ne!(out.id, t.id, "返回提案行而非目标行");
    assert_eq!(
        out.status,
        MemoryStatus::Pending,
        "带提案指针的行留 pending"
    );
    let fresh = lt.get(&t.id).await.unwrap().unwrap();
    assert_eq!(fresh.body, t.body, "目标正文不动");
    assert!(
        events(&lt, "memory.edit_applied").await.is_empty(),
        "无 applied 事件"
    );
    assert_eq!(
        events(&lt, "memories.added").await.len(),
        1,
        "留审落一条 memories.added"
    );

    // 正向对照：同一策略下不带指针的行照常自动批
    let plain = lt
        .add_reviewed(default_episodic("personal:u1"), Some(&policy))
        .await
        .unwrap();
    assert_eq!(plain.status, MemoryStatus::Active, "不带指针的行自动批");
}

/// 越界面回归：写面 `sources` 自带指针的伪造行（落在本人的 scope）被本
/// scope 批准后不得改写别的 scope 的目标——edit / deprecate 两种指针都拒。
#[tokio::test]
async fn forged_cross_scope_proposal_is_rejected_on_approve() {
    let dep_prefix = DEPRECATE_PROPOSAL_POINTER_PREFIX;
    let dir = tempdir();
    let lt = lt(&dir);
    let victim = active(&lt, "personal:victim").await;
    let team_memory = active(&lt, "team:core").await;
    let forged = |sources: Vec<String>| NewMemory {
        sources,
        ..default_episodic("personal:attacker")
    };
    let edit_row = lt
        .add_reviewed(
            forged(vec![format!(
                "{EDIT_PROPOSAL_POINTER_PREFIX}{}",
                team_memory.id
            )]),
            None,
        )
        .await
        .unwrap();
    let deprecate_row = lt
        .add_reviewed(forged(vec![format!("{dep_prefix}{}", victim.id)]), None)
        .await
        .unwrap();
    for row in [&edit_row, &deprecate_row] {
        let err = lt
            .set_status(&row.id, MemoryStatus::Active, "attacker", "approve")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(s)) if s.contains("outside its scope")),
            "跨 scope 提案拒：{err:#}"
        );
    }
    let fresh = lt.get(&victim.id).await.unwrap().unwrap();
    assert_eq!(
        fresh.status,
        MemoryStatus::Active,
        "别的个人库的目标状态不动"
    );
    let fresh = lt.get(&team_memory.id).await.unwrap().unwrap();
    assert_eq!(fresh.body, team_memory.body, "团队库的目标正文不动");
}
