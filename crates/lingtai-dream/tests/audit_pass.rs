//! 纠错级（audit_pass）行为测试（三分支仲裁场景）：
//! wiremock 假 chat 与 tempdir 库，覆盖三分支（spec §B2）——
//! contradictory 有 correction 新代旧（新条 active + 旧条归档 superseded
//! by + memories.approved 事件）/ 无 correction 作废旧条（no successor）、
//! coexist 双 active 不动作、unverifiable 兜底置 conflict 进 /review、
//! 归档后人工经 rollback 复活旧条，以及 consistent 不动、transcript
//! 缺失跳过、围栏 verdict 解析、坏 JSON / HTTP 5xx 计数跳过 vs 整轮
//! 不可达 Err、sample=0 空报告、请求形状（prompt 逐字、user JSON、
//! 24k 截断）与 dream.audit 事件。

use std::sync::Arc;

use lingtai_dream::audit_pass::AUDIT_SYSTEM_PROMPT;
use lingtai_dream::{AuditReport, audit_pass};
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_CONFLICT_OPENED;
use lingtai_types::model::{
    ConflictKind, ConflictStatus, MemoryStatus, MemoryType, NewMemory, NewTranscript,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
/// 不设 expect 次数：sample=0 / 无 active episodic 轮次不会触达 LLM，
/// drop 校验不得因此报错。
async fn chat_returning(assistant_content: &str) -> (MockServer, ChatClient) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": assistant_content}}]
        })))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    (server, chat)
}

fn chat_cfg(base: &str) -> ChatCfg {
    ChatCfg {
        base_url: base.to_string(),
        model: "test-chat-model".to_string(),
        api_key: None,
        enable_thinking: None,
    }
}

/// 整轮不可达路径：端口 1 属特权端口且在临时端口范围之外，直连必拒绝。
/// `with_no_proxy` 直连避免系统代理把"连接被拒"改写成 HTTP 502。
fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

async fn upsert_transcript(lt: &Lingtai, content: &str) -> lingtai_types::model::TranscriptRecord {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record
}

/// 一条 active episodic 记忆，sources 指向给定 transcript（`lt:t:<machine>:<date>:<id>`）。
async fn active_memory(
    lt: &Lingtai,
    title: &str,
    body: &str,
    transcript: Option<&lingtai_types::model::TranscriptRecord>,
) -> lingtai_types::model::Memory {
    let sources = transcript
        .map(|t| {
            let date = t.at.split('T').next().unwrap_or("");
            format!("lt:t:{}:{}:{}", t.machine, date, t.id)
        })
        .unwrap_or_else(|| "lt:t:mac-1:2026-11-15:01jdz0doesnotexist000000".into());
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![sources],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    })
    .await
    .unwrap()
}

/// 直查 memory_versions（version_no, actor, reason）：audit 置 conflict 时的
/// 快照/actor/reason 断言用（store 无版本读取 API，测试以独立连接只读直查；
/// WAL 模式允许与 Lingtai 实例并发读，路径按 open 约定 `<data_dir>/lingtai.db`）。
fn versions_of(data_dir: &std::path::Path, memory_id: &str) -> Vec<(i64, String, String)> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT version_no, actor, reason FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )
        .unwrap();
    stmt.query_map([memory_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// 直查 events 表的 memories.approved payload（沿 encode 测试同款
/// 只读连接——list_recent_events 不回 payload，需要逐条 payload 断言）。
fn approved_payloads(data_dir: &std::path::Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT payload FROM events WHERE kind = 'memories.approved' ORDER BY id ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .map(|p| serde_json::from_str(&p).unwrap())
        .collect()
}

/// 非触发面共用断言：零 conflicts 行 + 零 `conflicts.opened` 事件。
async fn assert_conflicts_empty(lt: &Lingtai) {
    assert!(
        lt.store
            .list_conflicts(None, &[], 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "非触发分支不落矛盾行"
    );
    assert!(
        lt.store
            .list_events_by_kind(EVENT_CONFLICT_OPENED, 10)
            .await
            .unwrap()
            .is_empty(),
        "非触发分支不落 conflicts.opened 事件"
    );
}

/// （spec §B2）分支 ②：contradictory 无 correction——audit 自身无新
/// 内容不产新条，只作废旧条（archived + no successor 落款，版本链快照
/// 可回滚）；全库不增条。保留请求形状断言（prompt 逐字 + user JSON）。
#[tokio::test]
async fn contradictory_without_correction_archives_old_no_successor() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(
        &lt,
        r#"[{"role":"user","content":"我们敲定用 npm 管依赖"}]"#,
    )
    .await;
    let m = active_memory(&lt, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。", Some(&t)).await;

    let (server, chat) = chat_returning(
        r#"{"verdict":"contradictory","reason":"流水显示实际敲定的是 npm 而非 pnpm"}"#,
    )
    .await;

    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        rep,
        AuditReport {
            checked: 1,
            superseded: 1,
            coexist: 0,
            unverifiable: 0,
            degraded: 0,
            skipped_no_transcript: 0,
            skipped_non_personal: 0,
            skipped_parse_fail: 0,
            errors: 0,
            redacted: 0,
        }
    );

    // 旧条作废（archived 不删除），versions 落 1 条快照：actor="dream"、
    // 固定落款（LLM 依据不进版本链——落款即判重锚，可 grep）
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(
        got.status,
        MemoryStatus::Archived,
        "分支②：无 correction 只作废旧条（软删可回滚）"
    );
    assert_eq!(got.body, m.body, "正文不动（仅状态位）");
    let versions = versions_of(dir.path(), &m.id);
    assert_eq!(versions.len(), 1, "versions 应 +1");
    assert_eq!(versions[0].0, 1);
    assert_eq!(versions[0].1, "dream");
    assert_eq!(
        versions[0].2, "audit: contradicted, no successor",
        "无 correction 的固定落款"
    );

    // 不产新条：全库仍只此一条
    let all = lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(all.len(), 1, "无 correction 不产新条");

    // dream.audit 事件落库（actor="dream"，报告字段入 payload）
    let events = lt.store.list_recent_events(5).await.unwrap();
    assert!(
        events.iter().any(
            |(_, kind, actor, _)| kind == lingtai_dream::EVENT_DREAM_AUDIT && actor == "dream"
        )
    );
    // 分支②无新条：不落 memories.approved
    assert!(
        approved_payloads(dir.path()).is_empty(),
        "无新条不落 memories.approved"
    );
    // 非触发面零矛盾行/零 opened 事件
    assert_conflicts_empty(&lt).await;

    // 请求形状：system=AUDIT_SYSTEM_PROMPT（逐字）；user=JSON {memory:{title,body}, transcript_content}
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(AUDIT_SYSTEM_PROMPT)
    );
    let user: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(user["memory"]["title"], json!("选型 pnpm"));
    assert_eq!(
        user["memory"]["body"],
        json!("本仓库统一用 pnpm 管理依赖。")
    );
    assert_eq!(
        user["transcript_content"],
        json!(r#"[{"role":"user","content":"我们敲定用 npm 管依赖"}]"#)
    );
}

/// （spec §B2）分支 ①：contradictory + correction 新代旧（UPDATE
/// 语义，mem0 形态）——correction 落新条 **active**（type/scope/tags/
/// sources/confidence 沿旧条，title 不沿：旧题可能同错），旧条版本链
/// 快照后归档（`superseded by <new_id>` 落款），新条逐条落
/// `memories.approved`（pipeline="audit"）。
#[tokio::test]
async fn contradictory_with_correction_supersedes_old_with_new_active() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(
        &lt,
        r#"[{"role":"user","content":"我们敲定用 npm 管依赖"}]"#,
    )
    .await;
    let mut old = NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("选型 pnpm".into()),
        body: "本仓库统一用 pnpm 管理依赖。".into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec!["工程".into()],
        sources: vec![format!(
            "lt:t:{}:{}:{}",
            t.machine,
            t.at.split('T').next().unwrap_or(""),
            t.id
        )],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: Some("2024-03-12T01:00:00Z".into()),
    };
    let m = lt.add(old.clone()).await.unwrap();
    old.sources = m.sources.clone(); // 落库侧指针形态以实际为准

    let (_s, chat) = chat_returning(
        r#"{"verdict":"contradictory","reason":"流水显示实际敲定的是 npm","correction":"本仓库统一用 npm 管理依赖。"}"#,
    )
    .await;

    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.superseded, rep.coexist, rep.unverifiable),
        (1, 1, 0, 0)
    );

    // 旧条归档，落款指向新条
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived, "旧条被新代旧归档");
    let versions = versions_of(dir.path(), &m.id);
    assert_eq!((versions.len(), versions[0].1.as_str()), (1, "dream"));
    let superseded_by = versions[0]
        .2
        .strip_prefix("audit: superseded by ")
        .expect("落款前缀 superseded by");
    assert!(!superseded_by.is_empty());

    // 新条：active、body=correction、type/scope/tags/sources/confidence 沿旧条
    let active = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Active), None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(active.len(), 1, "新条是唯一 active（旧条已归档）");
    let new = &active[0];
    assert_eq!(new.id, superseded_by, "落款指向的新条 id 即保留件");
    assert_eq!(new.body, "本仓库统一用 npm 管理依赖。");
    assert_eq!(new.type_, MemoryType::Episodic);
    assert_eq!(new.scope, "personal:hjx");
    assert_eq!(new.tags, vec!["工程".to_string()]);
    assert_eq!(new.sources, m.sources);
    assert_eq!(new.confidence, m.confidence);
    assert_eq!(new.title, None, "title 不沿旧条（旧题可能同错）");
    assert_eq!(
        new.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "更正条继承旧条的发生时间（讲的是同一件事）"
    );

    // memories.approved：pipeline="audit"、reason="auto: audit"、
    // memory_id=<新条>，actor="dream"（additive 区分人工批准）
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 1, "新条逐条落一条 approved 事件");
    assert_eq!(
        payloads[0],
        json!({
            "memory_id": new.id,
            "pipeline": "audit",
            "reason": "auto: audit",
        })
    );

    // dream.audit 事件随轮落库
    assert!(
        lt.store
            .list_recent_events(5)
            .await
            .unwrap()
            .iter()
            .any(
                |(_, kind, actor, _)| kind == lingtai_dream::EVENT_DREAM_AUDIT && actor == "dream"
            )
    );
}

/// （spec §B2）分支 ③：coexist——LLM 判两者皆真（视角/时间尺度
/// 不同），双 active 不动作（不落版本、不产新条）。
#[tokio::test]
async fn coexist_leaves_both_active_no_action() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容：短期用 pnpm 原型验证").await;
    let m = active_memory(&lt, "选型", "本仓库统一用 pnpm 管理依赖。", Some(&t)).await;

    let (_s, chat) =
        chat_returning(r#"{"verdict":"coexist","reason":"短期原型与长期选型并存皆真"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.superseded, rep.coexist, rep.unverifiable),
        (1, 0, 1, 0),
        "coexist 只计数不动作"
    );
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Active, "双 active 不动作");
    assert!(versions_of(dir.path(), &m.id).is_empty(), "不落版本快照");
    assert!(
        approved_payloads(dir.path()).is_empty(),
        "不产新条不落 approved 事件"
    );
}

/// （spec §B2）分支 ④：unverifiable——证据链断裂不硬裁，conflict
/// 兜底进 /review（conflict 状态保留给 unverifiable）。
/// 追加：落 conflicts 行（kind=
/// audit_unverifiable、left=记忆 id、right=NULL 单侧、status=open、
/// owner=记忆 scope 反解、evidence=LLM 依据脱敏摘要）+ `conflicts.opened`
/// 事件（payload 四键，right=null）——既有置 Conflict 行为不变（纯追加）。
#[tokio::test]
async fn unverifiable_marks_conflict_for_human_review() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容与记忆陈述无关").await;
    let m = active_memory(&lt, "选型", "本仓库统一用 pnpm 管理依赖。", Some(&t)).await;

    let (_s, chat) =
        chat_returning(r#"{"verdict":"unverifiable","reason":"流水中找不到依据"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.superseded, rep.coexist, rep.unverifiable),
        (1, 0, 0, 1)
    );
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(
        got.status,
        MemoryStatus::Conflict,
        "unverifiable 兜底进 /review"
    );
    let versions = versions_of(dir.path(), &m.id);
    assert_eq!((versions.len(), versions[0].1.as_str()), (1, "dream"));
    assert_eq!(
        versions[0].2, "audit: unverifiable, needs human review",
        "固定落款（人工排查可 grep）"
    );

    // conflicts 行（单侧——right NULL，裁决对象即 left）
    let rows = lt.store.list_conflicts(None, &[], 10, 0).await.unwrap();
    assert_eq!(rows.len(), 1, "unverifiable 恰落一行矛盾记录");
    let row = &rows[0];
    assert_eq!(row.kind, ConflictKind::AuditUnverifiable, "两源枚举之二");
    assert_eq!(row.left_id, m.id, "left = 被标记记忆");
    assert_eq!(row.right_id, None, "单侧形态：right NULL");
    assert_eq!(row.status, ConflictStatus::Open, "初态 open");
    assert_eq!(
        row.owner, "hjx",
        "owner = 记忆 scope personal:hjx 反解（default_user=default 下具名自映射）"
    );
    assert_eq!(
        row.evidence.as_deref(),
        Some("流水中找不到依据"),
        "evidence = LLM 依据（关态直通）"
    );
    assert_eq!(row.resolution, None);
    assert_eq!(row.resolved_by, None);
    assert_eq!(row.resolved_at, None);
    assert!(!row.created_at.is_empty());
    assert_eq!(
        lt.store.get_conflict(&row.id).await.unwrap().as_ref(),
        Some(row),
        "get_conflict 命中同形"
    );

    // conflicts.opened 事件：actor=dream、payload 四键（right 显式 null）
    let evs = lt
        .store
        .list_events_by_kind(EVENT_CONFLICT_OPENED, 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "恰一条 opened 事件");
    assert_eq!(evs[0].actor, "dream");
    assert_eq!(evs[0].kind, EVENT_CONFLICT_OPENED);
    assert_eq!(
        evs[0].payload,
        json!({
            "conflict_id": row.id,
            "left": m.id,
            "right": null,
            "kind": "audit_unverifiable",
        }),
        "payload 键面：conflict_id/left/right/kind（additive）"
    );
}

/// （spec §B2）回滚路径：分支 ① 归档旧条后，人工可翻案——直接
/// set_status 复活被状态机拒绝（archived→其他一律拒绝，复活走 rollback，
/// 既有裁定不松动），经版本链 rollback 整体覆盖回 active 合法；
/// 新条不受扰（人工翻案 = 双 active 并存，由人接管裁决）。
#[tokio::test]
async fn rollback_after_supersede_restores_old_active() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(
        &lt,
        r#"[{"role":"user","content":"我们敲定用 npm 管依赖"}]"#,
    )
    .await;
    let m = active_memory(&lt, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。", Some(&t)).await;

    let (_s, chat) = chat_returning(
        r#"{"verdict":"contradictory","reason":"流水显示实际敲定的是 npm","correction":"本仓库统一用 npm 管理依赖。"}"#,
    )
    .await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(rep.superseded, 1);
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived
    );

    // set_status 复活 archived → active：状态机拒绝（复活走 rollback）
    let err = lt
        .set_status(&m.id, MemoryStatus::Active, "human:hjx", "人工翻案")
        .await
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("illegal"),
        "archived 直接复活应被拒：{err:#}"
    );

    // rollback 到 v1（归档前快照）整体覆盖：status/content 全还原
    let revived = lt.rollback(&m.id, 1, "human:hjx").await.unwrap();
    assert_eq!(
        revived.status,
        MemoryStatus::Active,
        "人工经 rollback 合法翻回 active"
    );
    assert_eq!(revived.body, m.body);
    // 新条不受扰：仍 active（人工翻案后双 active，由人接管）
    let active = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Active), None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(active.len(), 2, "旧条复活 + 新条保留 = 双 active");
}

#[tokio::test]
async fn consistent_leaves_memory_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容：统一用 pnpm").await;
    let m = active_memory(&lt, "选型", "本仓库统一用 pnpm 管理依赖。", Some(&t)).await;

    // consistent：不动（三分支里的"现状保留"分支）
    let (_s, chat) = chat_returning(r#"{"verdict":"consistent","reason":"流水支持"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(rep.checked, 1);
    assert_eq!((rep.superseded, rep.coexist, rep.unverifiable), (0, 0, 0));
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Active);
    assert!(
        versions_of(dir.path(), &m.id).is_empty(),
        "consistent 不落版本快照"
    );
    assert_conflicts_empty(&lt).await;
}

/// 伴生：audit 侧 evidence 同经 redact 通道——开态下 LLM 依据
/// 中的凭据形态替换为 `[REDACTED:*]` 后入表，命中计入报告 redacted。
#[tokio::test]
async fn unverifiable_evidence_redacted_when_redact_on() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容与记忆陈述无关").await;
    let m = active_memory(&lt, "选型", "本仓库统一用 pnpm 管理依赖。", Some(&t)).await;

    let (_s, chat) = chat_returning(
        r#"{"verdict":"unverifiable","reason":"流水无依据，回显 token ghp_abcdefghijklmnopqrst 无从对照"}"#,
    )
    .await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, true, None)
        .await
        .unwrap();
    assert_eq!(rep.unverifiable, 1);
    assert!(rep.redacted >= 1, "命中计入报告（实测 {}）", rep.redacted);
    let rows = lt.store.list_conflicts(None, &[], 10, 0).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].left_id, m.id, "单侧行指向被标记记忆");
    let evidence = rows[0].evidence.as_deref().unwrap_or_default();
    assert!(
        evidence.contains("[REDACTED:github_token"),
        "凭据形态替换后入表：{evidence}"
    );
    assert!(
        !evidence.contains("ghp_abcdefghijklmnopqrst"),
        "原凭据不得入表：{evidence}"
    );
}

#[tokio::test]
async fn missing_transcript_counts_skipped_no_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // sources 指向不存在的 transcript id
    let dangling = active_memory(&lt, "悬空", "来源指向已被覆盖删除的 transcript。", None).await;
    // sources 完全没有 lt:t: 指针（无从对照）
    let no_pointer = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("无指针".into()),
            body: "手工录入、无 transcript 来源的记忆。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:file:notes/x.md".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 10, false, None)
        .await
        .unwrap();
    assert_eq!(
        rep,
        AuditReport {
            checked: 0,
            superseded: 0,
            coexist: 0,
            unverifiable: 0,
            degraded: 0,
            skipped_no_transcript: 2,
            skipped_non_personal: 0,
            skipped_parse_fail: 0,
            errors: 0,
            redacted: 0,
        }
    );
    // 不触达 LLM，两条均不动
    assert!(server.received_requests().await.unwrap().is_empty());
    for id in [&dangling.id, &no_pointer.id] {
        let got = lt.store.get_memory(id).await.unwrap().unwrap();
        assert_eq!(got.status, MemoryStatus::Active);
        assert!(versions_of(dir.path(), id).is_empty());
    }
}

#[tokio::test]
async fn fenced_verdict_json_is_parsed_not_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容").await;
    let m = active_memory(
        &lt,
        "围栏",
        "模型把 verdict JSON 包在围栏里也要能解析。",
        Some(&t),
    )
    .await;

    let (_s, chat) = chat_returning(
        "```json\n{\"verdict\":\"contradictory\",\"reason\":\"流水与记忆陈述相反\"}\n```",
    )
    .await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(rep.checked, 1);
    assert_eq!(rep.superseded, 1, "围栏包裹的 verdict 正常解析并生效");
    assert_eq!(rep.skipped_parse_fail, 0);
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(
        versions_of(dir.path(), &m.id)[0].2,
        "audit: contradicted, no successor"
    );
}

#[tokio::test]
async fn chitchat_wrapped_verdict_json_is_parsed() {
    // 递延：verdict 围栏前后夹闲聊文本 → 切片提取后正常解析生效
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容").await;
    let m = active_memory(&lt, "闲聊", "裁决 JSON 前后有闲聊也要能解析。", Some(&t)).await;

    let (_s, chat) = chat_returning(
        "裁决如下：\n```json\n{\"verdict\":\"contradictory\",\"reason\":\"流水与记忆陈述相反\"}\n```\n请参考原文。",
    )
    .await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(rep.checked, 1);
    assert_eq!(rep.superseded, 1, "闲聊包裹的 verdict 正常解析并生效");
    assert_eq!(rep.skipped_parse_fail, 0);
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(
        versions_of(dir.path(), &m.id)[0].2,
        "audit: contradicted, no successor"
    );
}

#[tokio::test]
async fn bad_json_counts_parse_fail_and_memory_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容").await;
    let m = active_memory(&lt, "坏输出", "LLM 输出坏 JSON 时该条跳过。", Some(&t)).await;

    let (_s, chat) = chat_returning("这不是 JSON 对象（坏输出演示）").await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(rep.skipped_parse_fail, 1);
    assert_eq!(rep.checked, 0);
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Active);
    assert!(versions_of(dir.path(), &m.id).is_empty());
}

#[tokio::test]
async fn llm_5xx_counts_error_but_unreachable_errs_round() {
    // HTTP 5xx：该条失败（errors 计数），记忆不动
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "第一条内容").await;
    let m = active_memory(&lt, "五佰", "上游 5xx 时该条跳过不计入 checked。", Some(&t)).await;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .expect(1)
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(rep.errors, 1);
    assert_eq!(rep.checked, 0);
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );

    // ChatClient 整轮不可达（连接被拒）→ Err
    let dead = dead_chat();
    let err = audit_pass(Arc::clone(&lt), &dead, "default", 5, false, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains(&m.id),
        "整轮失败错误应携带中断处的记忆 id：{err:#}"
    );
}

#[tokio::test]
async fn sample_zero_returns_empty_report_without_llm_or_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = upsert_transcript(&lt, "会话内容").await;
    active_memory(&lt, "抽零", "sample=0 时不得抽样也不得调用 LLM。", Some(&t)).await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 0, false, None)
        .await
        .unwrap();
    assert_eq!(rep, AuditReport::default(), "sample=0 → 全零报告");
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(
        !lt.store
            .list_recent_events(5)
            .await
            .unwrap()
            .iter()
            .any(|(_, kind, _, _)| kind == lingtai_dream::EVENT_DREAM_AUDIT),
        "空转轮不落 dream.audit 事件"
    );
}

#[tokio::test]
async fn long_transcript_truncated_to_24k_chars_in_request() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = "字".repeat(30_000);
    let t = upsert_transcript(&lt, &content).await;
    active_memory(
        &lt,
        "长文",
        "超长 transcript 送审前截断到 24k chars。",
        Some(&t),
    )
    .await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"ok"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(rep.checked, 1);

    let reqs = server.received_requests().await.expect("captured requests");
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    let user: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let content = user["transcript_content"].as_str().unwrap();
    assert_eq!(
        content.chars().count(),
        24_000,
        "transcript_content 截断到 24_000 chars"
    );
    assert!(content.chars().all(|c| c == '字'));
}

// ---- 新格式内容寻址指针的哈希门控对照 ----

use lingtai_dream::encode::content_hash16;
use lingtai_types::model::TranscriptRecord;

/// 指定会话的 transcript 落库（既有 helper 固定 s-1，此处参数化以免互踩）。
async fn upsert_session_transcript(
    lt: &Lingtai,
    session_id: &str,
    content: &str,
) -> TranscriptRecord {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: session_id.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record
}

/// 一条 active episodic，sources 为新格式内容寻址指针
/// `lt:t:<machine>:<session_id>:<hash16>`（encode 产物形状）。
async fn new_format_memory(
    lt: &Lingtai,
    title: &str,
    body: &str,
    machine: &str,
    session_id: &str,
    hash16: &str,
) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:default".into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:t:{machine}:{session_id}:{hash16}")],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    })
    .await
    .unwrap()
}

/// 会话最新行内容哈希 == 指针 hash16（原文逐字节在场）→ 照常对照：
/// LLM 收到的 transcript_content 即该行原文，裁决照常生效。
#[tokio::test]
async fn new_format_same_hash_compares_against_latest_row() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = r#"[{"role":"user","content":"我们敲定用 npm 管依赖"}]"#;
    let t = upsert_session_transcript(&lt, "s-h", content).await;
    let m = new_format_memory(
        &lt,
        "选型 pnpm",
        "本仓库统一用 pnpm 管理依赖。",
        &t.machine,
        &t.session_id,
        &content_hash16(content),
    )
    .await;

    let (server, chat) = chat_returning(
        r#"{"verdict":"contradictory","reason":"流水显示实际敲定的是 npm 而非 pnpm"}"#,
    )
    .await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.superseded, rep.skipped_no_transcript),
        (1, 1, 0),
        "同哈希：原文在场，照常对照并生效"
    );
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(
        versions_of(dir.path(), &m.id)[0].2,
        "audit: contradicted, no successor"
    );

    // 送审原文 = 底账行内容逐字节（内容寻址命中的就是编码时原文）
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1);
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    let user: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(user["transcript_content"], json!(content));
}

/// 哈希不等（Rewrite/Growth 后行内容已非编码时原文）→ 优雅跳过计
/// skipped_no_transcript、不触 LLM、记忆不动（对照会产伪矛盾，跳过是
/// 诚实行为）；同库旧格式指针记忆不受扰、照常回表对照。
#[tokio::test]
async fn new_format_hash_mismatch_skips_and_legacy_unaffected() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 新格式：会话最新行是 Rewrite 后的另一分支，指针哈希属已消亡的旧分支
    let latest = upsert_session_transcript(&lt, "s-h", "回退后的另一分支流水").await;
    let stale = new_format_memory(
        &lt,
        "旧分支记忆",
        "回退前分支的决策记忆。",
        &latest.machine,
        &latest.session_id,
        &content_hash16("旧分支的会话流水"),
    )
    .await;
    // 旧格式：同库可正常回表的指针（既有路径）
    let legacy_t = upsert_session_transcript(&lt, "s-1", "旧格式会话内容").await;
    let legacy = active_memory(&lt, "旧格式", "旧格式指针照常对照。", Some(&legacy_t)).await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"支持"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.skipped_no_transcript),
        (1, 1),
        "旧格式 checked、新格式哈希不等跳过"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "仅旧格式触 LLM"
    );
    assert_eq!(
        lt.store
            .get_memory(&stale.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "哈希不等的记忆不动（不产伪矛盾）"
    );
    assert!(
        versions_of(dir.path(), &stale.id).is_empty(),
        "跳过不落版本快照"
    );
    assert_eq!(
        lt.store
            .get_memory(&legacy.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "旧格式路径不受扰（consistent 不动）"
    );
}

/// 新格式指针查无会话行（transcripts 行被清）→ 同 skipped_no_transcript。
#[tokio::test]
async fn new_format_missing_session_row_skips() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = new_format_memory(
        &lt,
        "无行",
        "指针指向已无 transcript 行的会话。",
        "mac-1",
        "s-gone",
        &content_hash16("任意内容"),
    )
    .await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!((rep.checked, rep.skipped_no_transcript), (0, 1));
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
}

/// （Fix R1，审查 F1）二段残形指针 `lt:t:<非空段>:<hash16>`（漏 session 段）
/// 被 audit 抽中：优雅跳过计 skipped_no_transcript——不 panic、不触 LLM、
/// 记忆不动、不落版本快照（解析 None 后回落旧格式回表路径，末段 hash16
/// 查无行）。
#[tokio::test]
async fn two_segment_residual_pointer_skips_gracefully_in_audit() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("残形指针".into()),
            body: "漏 session 段的新格式残形指针不得 panic。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:t:onlyseg:0123456789abcdef".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.skipped_no_transcript),
        (0, 1),
        "残形指针优雅跳过（不 panic）"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(versions_of(dir.path(), &m.id).is_empty());
}

// ---- audit 指针 owner 判定 ----

/// 指定 owner 的会话 transcript 落库（既有 helper 固定 default，此处参数化）。
async fn upsert_owner_session(
    lt: &Lingtai,
    owner: &str,
    session_id: &str,
    content: &str,
) -> TranscriptRecord {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: owner.into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: session_id.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record
}

/// 新格式内容寻址指针 + 指定 scope 的 active episodic（owner 反解的判定输入）。
async fn new_format_memory_in_scope(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    body: &str,
    machine: &str,
    session_id: &str,
    hash16: &str,
) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:t:{machine}:{session_id}:{hash16}")],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    })
    .await
    .unwrap()
}

/// 新格式指针的 owner 从记忆 scope `personal:<owner>` 反解：
/// 本人记忆（scope 与 transcript owner 一致）取**该 owner** 会话最新行照常
/// 对照；他人库的记忆指向同一会话哈希 → 该 owner 名下查无会话行 → 优雅
/// 跳过（跨租户不串审计）。
#[tokio::test]
async fn new_format_pointer_owner_resolves_from_personal_scope() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = r#"[{"role":"user","content":"alice 敲定用 npm"}]"#;
    let t = upsert_owner_session(&lt, "alice", "s-own", content).await;
    let hash = content_hash16(content);

    let own = new_format_memory_in_scope(
        &lt,
        "personal:alice",
        "alice 选型",
        "alice 统一用 npm 管依赖。",
        &t.machine,
        &t.session_id,
        &hash,
    )
    .await;
    let foreign = new_format_memory_in_scope(
        &lt,
        "personal:bob",
        "bob 冒用",
        "bob 库里指向 alice 会话哈希的记忆。",
        &t.machine,
        &t.session_id,
        &hash,
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"verdict":"contradictory","reason":"流水显示 alice 敲定的是 npm"}"#)
            .await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.superseded, rep.skipped_no_transcript),
        (1, 1, 1),
        "本人对照生效；他人库指针查无该 owner 会话行 → 跳过"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "仅本人记忆触 LLM"
    );
    assert_eq!(
        lt.store.get_memory(&own.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived,
        "本人记忆照常裁决（无 correction → 作废归档）"
    );
    assert_eq!(
        lt.store
            .get_memory(&foreign.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "他人库记忆不动（owner 反解隔离）"
    );
}

/// 非 personal scope（team: 等）的新格式指针记忆：无从归属
/// 捕获者 owner → 诚实跳过计 skipped_non_personal（独立明细计数，不与
/// 悬空指针的 skipped_no_transcript 混桶）；不触 LLM、记忆不动。
#[tokio::test]
async fn non_personal_scope_new_pointer_skips_with_counter() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = new_format_memory_in_scope(
        &lt,
        "team:eng",
        "团队记忆",
        "团队共享记忆指向个人会话指针，无从归属捕获者。",
        "mac-1",
        "s-team",
        &content_hash16("任意会话内容"),
    )
    .await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let rep = audit_pass(Arc::clone(&lt), &chat, "default", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (
            rep.checked,
            rep.skipped_no_transcript,
            rep.skipped_non_personal
        ),
        (0, 0, 1),
        "非 personal scope 的新格式指针 → skipped_non_personal 独立计数"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(versions_of(dir.path(), &m.id).is_empty());
}

// ---- audit 反解与 encode 映射同源 ----

/// default_user="accept" 配置下（未鉴权部署）：encode 产物落
/// `personal:accept`（owner=default 行经映射）；audit 以**同一** default_user
/// 反解——scope `personal:accept` → owner "default" → 哈希门控对照可达
/// （不因 latest_transcript_for 查错 owner 而全体退化 skip）。encode→audit
/// 全链路闭环验证。
#[tokio::test]
async fn audit_resolves_configured_default_user_scope_to_default_owner() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let content = r#"[{"role":"user","content":"我们敲定用 npm"}]"#;
    let t = upsert_session_transcript(&lt, "s-acc", content).await; // owner=default

    // encode（default_user="accept"）：产物落 personal:accept:lingtai
    // （映射 + 目录名 fallback——upsert helper 的 project 列
    // "lingtai"，LLM 输出无 project）
    let (_se, chat_e) = chat_returning(
        r#"[{"title":"选型 pnpm","body":"本仓库统一用 pnpm 管理依赖。","tags":["工程"],"type":"episodic"}]"#,
    )
    .await;
    let erep = lingtai_dream::encode_pass(
        Arc::clone(&lt),
        &chat_e,
        &chat_e,
        "accept",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(erep.memories_created, 1);
    let mems = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:accept:lingtai".to_string()][..]),
            None,
            None,
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(
        mems.len(),
        1,
        "encode 落 personal:accept:lingtai（映射 + 目录名段）"
    );
    assert_eq!(
        mems[0].sources,
        vec![format!(
            "lt:t:{}:{}:{}",
            t.machine,
            t.session_id,
            content_hash16(content)
        )]
    );
    // encode 产物是 pending；audit 只抽 active——批准入池再审
    lt.set_status(&mems[0].id, MemoryStatus::Active, "test", "入池送审")
        .await
        .unwrap();
    let m = &mems[0];

    // audit（同 default_user="accept"）：scope personal:accept 反解 owner
    // "default" → default 行在场 → 哈希门控对照可达 → 裁决生效
    let (_sa, chat_a) = chat_returning(
        r#"{"verdict":"contradictory","reason":"流水显示实际敲定的是 npm 而非 pnpm"}"#,
    )
    .await;
    let rep = audit_pass(Arc::clone(&lt), &chat_a, "accept", 5, false, None)
        .await
        .unwrap();
    assert_eq!(
        (rep.checked, rep.superseded, rep.skipped_no_transcript),
        (1, 1, 0),
        "映射同源：对照可达且裁决生效（不退化 skip）"
    );
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived
    );
}
