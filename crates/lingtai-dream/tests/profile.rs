//! 画像级（profile_pass，M12-TB）行为测试：wiremock 假 chat 与 tempdir 库，
//! 覆盖聚合输入正确性（scope/type/status/排除既有画像件）、产出 active
//! user 型画像（M30 自动批准 + memories.approved 事件；source 键正确）、
//! 幂等（内容不变不更新、版本链不动；输入水位未动整轮安静跳过）、既有
//! 画像的版本链更新（M30：落点沿 `new` 同 active、无新批准事件）、无
//! user+feedback 型记忆时空报告（不触 LLM、不落事件）、LLM 失败分类
//! （宕机 Err / HTTP 5xx / 坏 JSON）、请求形状与 dream.profile 事件。

use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_core::llm::{ChatCfg, ChatClient};
use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
use lingtai_dream::profile::{PROFILE_SYSTEM_PROMPT, profile_memo_key, profile_source};
use lingtai_dream::{ProfileReport, profile_pass};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PROFILE_JSON: &str =
    "{\"profile\":\"偏好中文回复与简洁代码注释，重视迁移步骤完整性。\",\"tags\":[\"偏好\"]}";

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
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
fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

fn new_mem(type_: MemoryType, scope: &str, body: &str, status: MemoryStatus) -> NewMemory {
    NewMemory {
        type_,
        scope: scope.into(),
        title: None,
        body: body.into(),
        confidence: 0.7,
        status,
        tags: vec![],
        sources: vec![],
    }
}

/// 聚合面的典型播种：两合格（active user/feedback in personal:default）+
/// 三不合格（类型/scope/状态各一）。scope 不合格例用**非 personal** 的
/// team: 库——M18 Task 4 起 personal 库各有其 owner 轮（跨 personal 库
/// 的隔离见 `profile_dual_owner_each_distills_own_library`），单 owner
/// 聚合内会被排除的是非 personal scope。
async fn seed_mixture(lt: &Lingtai) -> Vec<Memory> {
    let mut ok = Vec::new();
    for (t, body) in [
        (MemoryType::User, "用户偏好：回复一律用中文。"),
        (MemoryType::Feedback, "反馈：迁移步骤要给完整命令。"),
    ] {
        ok.push(
            lt.add(new_mem(t, "personal:default", body, MemoryStatus::Active))
                .await
                .unwrap(),
        );
    }
    let _ = lt
        .add(new_mem(
            MemoryType::Episodic,
            "personal:default",
            "单次会话记录不该进画像。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
    let _ = lt
        .add(new_mem(
            MemoryType::User,
            "team:other",
            "非 personal 库不进个人画像。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
    let _ = lt
        .add(new_mem(
            MemoryType::User,
            "personal:default",
            "待审条目未批准不进画像。",
            MemoryStatus::Pending,
        ))
        .await
        .unwrap();
    ok
}

async fn profile_rows(lt: &Lingtai) -> Vec<Memory> {
    lt.store
        .list_memories(Some(&MemoryType::User), None, None, 100, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.sources.iter().any(|s| s == &profile_source("default")))
        .collect()
}

async fn profile_event_count(lt: &Lingtai) -> usize {
    lt.store
        .list_recent_events(50)
        .await
        .unwrap()
        .iter()
        .filter(|(_, kind, actor, _)| kind == "dream.profile" && actor == "dream")
        .count()
}

/// 直查 events 表的 memories.approved payload（M30；沿 encode 测试同款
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

/// 假 chat 收到的 user 消息全文（拼接全部请求体解析出的 user content）。
async fn sent_user_messages(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter_map(|r| {
            let v: serde_json::Value = serde_json::from_slice(&r.body).ok()?;
            Some(v["messages"][1]["content"].as_str()?.to_string())
        })
        .collect()
}

/// 聚合输入正确 + 产出 active user 型画像（M30 自动批准 + approved 事件；
/// source 键、body/tags、dream.profile 事件）+ 请求形状（system prompt
/// 常量原样在位）。
#[tokio::test]
async fn profile_distills_active_user_memory_with_correct_input() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let ok = seed_mixture(&lt).await;

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();

    assert_eq!(report.memories_scanned, 2, "只聚合两合格条：{report:?}");
    assert_eq!(report.created, 1);
    assert_eq!(report.updated, 0);
    assert_eq!(report.skipped_unchanged, 0);

    // 请求形状：system 常量原样 + user 载荷含合格条、不含不合格条
    let msgs = sent_user_messages(&server).await;
    assert_eq!(msgs.len(), 1, "单次 LLM 调用：{msgs:?}");
    let sys: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(
        sys["messages"][0]["content"].as_str(),
        Some(PROFILE_SYSTEM_PROMPT)
    );
    for m in &ok {
        assert!(msgs[0].contains(&m.body), "合格条正文应进输入：{}", m.body);
    }
    for bad in ["单次会话记录", "非 personal 库", "待审条目"] {
        assert!(!msgs[0].contains(bad), "不合格条不得进输入：{bad}");
    }

    // 落点：active user 型（M30 自动批准）、单键 source、body/tags 来自 LLM
    let rows = profile_rows(&lt).await;
    assert_eq!(rows.len(), 1, "单键 upsert：{:?}", rows);
    let p = &rows[0];
    // M30: 政策——profile 自动批准（spec §B1，推翻 R-M12-3）
    assert_eq!(p.status, MemoryStatus::Active);
    assert_eq!(p.type_, MemoryType::User);
    assert_eq!(p.scope, "personal:default");
    assert_eq!(p.sources, vec![profile_source("default")]);
    assert_eq!(p.body, "偏好中文回复与简洁代码注释，重视迁移步骤完整性。");
    assert_eq!(p.tags, vec!["偏好".to_string()]);

    // 事件随轮落库
    assert_eq!(profile_event_count(&lt).await, 1);

    // M30: 自动批准审计事件——memories.approved（actor=dream；payload 带
    // memory_id / pipeline="profile" / reason `auto:` 前缀，additive 区分
    // 人工批准）。kind 常量锁定（跨 task 契约：与 encode/upgrade 同常量）
    assert_eq!(lingtai_core::APPROVED_EVENT_KIND, "memories.approved");
    let events = lt.store.list_recent_events(10).await.unwrap();
    assert!(
        events
            .iter()
            .any(|(_, kind, actor, _)| kind == "memories.approved" && actor == "dream"),
        "events 表应含 kind=memories.approved、actor=dream：{events:?}"
    );
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 1, "新建恰一条 approved 事件");
    assert_eq!(
        payloads[0]["memory_id"], p.id,
        "payload.memory_id 指向画像件"
    );
    assert_eq!(payloads[0]["pipeline"], "profile");
    assert_eq!(payloads[0]["reason"], "auto: profile");
}

/// 输入水位未动 → 整轮安静跳过（零重送 LLM、零事件——M6 稳态安静同款）。
#[tokio::test]
async fn profile_steady_state_round_is_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    seed_mixture(&lt).await;

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let r1 = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(r1.created, 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    let r2 = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(r2, ProfileReport::default(), "稳态轮全零报告：{r2:?}");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "输入未动不得重送 LLM"
    );
    assert_eq!(profile_event_count(&lt).await, 1, "稳态轮不落事件");
}

/// 幂等判重：输入水位动了但归纳内容未变 → 不更新（版本链不动、
/// modified_at 不动），skipped_unchanged 计数。
#[tokio::test]
async fn profile_content_unchanged_skips_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    seed_mixture(&lt).await;

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let _ = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    let before = profile_rows(&lt).await.into_iter().next().unwrap();

    // 推进输入水位（直接老化 memo——等价于"输入集曾变化"的下一轮）
    lt.store
        .set_dream_state(&profile_memo_key("default"), "0")
        .await
        .unwrap();

    let r2 = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(r2.memories_scanned, 2);
    assert_eq!(r2.skipped_unchanged, 1, "内容未变不更新：{r2:?}");
    assert_eq!(r2.created, 0);
    assert_eq!(r2.updated, 0);
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "重送了一次"
    );

    let after = profile_rows(&lt).await.into_iter().next().unwrap();
    assert_eq!(after.id, before.id);
    assert_eq!(
        after.modified_at, before.modified_at,
        "未更新不刷 modified_at"
    );
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM memory_versions WHERE memory_id = ?1",
            [&after.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0, "版本链不动（幂等 = 无新快照）");
}

/// 既有画像（已批准 active 的 v1）内容变化 → 同 id 版本链更新（旧行快照
/// 进版本链、actor=dream）。M30：落点沿共享 `new` 同为 active（自动批准
/// 政策下归纳产物直接生效）；update 分支代码不动（actor/reason 沿现状），
/// 且 update 非新批准——**不另落** memories.approved 事件。
#[tokio::test]
async fn profile_updates_existing_via_version_chain() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    seed_mixture(&lt).await;
    let v1 = lt
        .add(NewMemory {
            type_: MemoryType::User,
            scope: "personal:default".into(),
            title: None,
            body: "旧画像：只记录了早期偏好。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![profile_source("default")],
        })
        .await
        .unwrap();

    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.updated, 1, "{report:?}");
    assert_eq!(report.created, 0);

    let rows = profile_rows(&lt).await;
    assert_eq!(rows.len(), 1, "单键 upsert：不另起新行");
    let p = &rows[0];
    assert_eq!(p.id, v1.id, "存在则同 id 更新");
    // M30: 政策——profile 自动批准（spec §B1，推翻 R-M12-3）；update 分支
    // 沿共享 `new` 落 active（代码不动）
    assert_eq!(p.status, MemoryStatus::Active, "落点沿 new 同 active");
    assert_eq!(p.body, "偏好中文回复与简洁代码注释，重视迁移步骤完整性。");

    // 版本链：旧行快照在位、actor=dream、reason 可 grep
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT actor, reason FROM memory_versions WHERE memory_id = ?1 \
             ORDER BY version_no ASC",
        )
        .unwrap();
    let snaps: Vec<(String, Option<String>)> = stmt
        .query_map([&v1.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(snaps.len(), 1, "一次更新一格快照");
    assert_eq!(snaps[0].0, "dream");
    assert!(
        snaps[0]
            .1
            .as_deref()
            .unwrap_or_default()
            .contains("profile"),
        "reason 可 grep：{:?}",
        snaps[0].1
    );

    // 更新分支回归（M30）：无新 memories.approved 事件（update 非新批准）
    assert!(
        approved_payloads(dir.path()).is_empty(),
        "update 分支不得落 memories.approved"
    );
}

/// 无 user+feedback 型 active 记忆 → 空报告（不触 LLM、不落事件）。
#[tokio::test]
async fn profile_empty_when_no_qualifying_memories() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let _ = lt
        .add(new_mem(
            MemoryType::Episodic,
            "personal:default",
            "只有情景记忆。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
    let _ = lt
        .add(new_mem(
            MemoryType::User,
            "personal:default",
            "待审的用户偏好。",
            MemoryStatus::Pending,
        ))
        .await
        .unwrap();

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report, ProfileReport::default());
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "不触 LLM"
    );
    assert_eq!(profile_event_count(&lt).await, 0, "空报告不落事件");
    assert!(profile_rows(&lt).await.is_empty());
}

/// LLM 失败分类（沿编码级口径）：宕机（连接拒绝）→ 整轮 Err；HTTP 5xx →
/// skipped_llm_error 计数（事件照落，memo 不写、下轮重试）；坏 JSON →
/// skipped_parse_fail。
#[tokio::test]
async fn profile_llm_failure_classification() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    seed_mixture(&lt).await;

    // 宕机：整轮 Err（调度层 warn 后下轮重试）
    let err = profile_pass(Arc::clone(&lt), &dead_chat(), "default", true)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("unreachable"),
        "整轮不可达文案：{err:#}"
    );
    assert!(profile_rows(&lt).await.is_empty(), "不可达不产画像");
    assert_eq!(profile_event_count(&lt).await, 0);

    // HTTP 500：单轮失败计数（事件照落；memo 不写 → 下轮重试）
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.skipped_llm_error, 1, "{report:?}");
    assert_eq!(report.created, 0);
    assert_eq!(
        profile_event_count(&lt).await,
        1,
        "失败轮照落事件（有动作）"
    );
    // memo 未写：换好 chat 立即重试成功
    let (_ok_server, ok_chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &ok_chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.created, 1, "失败不落 memo，下轮重试成功");

    // 坏 JSON：解析失败计数
    let dir2 = tempfile::tempdir().unwrap();
    let lt2 = Arc::new(Lingtai::open(dir2.path()).unwrap());
    seed_mixture(&lt2).await;
    let (_bad_server, bad_chat) = chat_returning("这不是 JSON").await;
    let report = profile_pass(Arc::clone(&lt2), &bad_chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.skipped_parse_fail, 1, "{report:?}");
    assert!(profile_rows(&lt2).await.is_empty());
}

/// redact 接线（M11 同款四管）：输入侧记忆正文脱敏后再送 LLM（请求体里
/// 只有 [REDACTED:*] 标记），产出侧画像 body 入库前再过一道。
#[tokio::test]
async fn profile_redacts_input_and_output() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let _ = lt
        .add(new_mem(
            MemoryType::Feedback,
            "personal:default",
            "部署密钥 sk-abcdef0123456789abcdef0123456789abcdef01234567 要轮换。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();

    let leaking = "{\"profile\":\"用户持有密钥 sk-abcdef0123456789abcdef0123456789abcdef01234567。\",\"tags\":[]}";
    let (server, chat) = chat_returning(leaking).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert!(report.redacted >= 2, "输入+产出两道网均有命中：{report:?}");

    // 输入侧：请求体不含原文明文
    let body =
        String::from_utf8(server.received_requests().await.unwrap()[0].body.clone()).unwrap();
    assert!(
        !body.contains("sk-abcdef0123456789"),
        "输入侧已脱敏：{body}"
    );
    assert!(body.contains("[REDACTED:"), "替换标记在位：{body}");

    // 产出侧：落库 body 不含回显明文
    let rows = profile_rows(&lt).await;
    assert!(
        !rows[0].body.contains("sk-abcdef0123456789"),
        "产出侧已脱敏"
    );
    assert!(rows[0].body.contains("[REDACTED:"));
}

/// M18 Task 4（R-M18-10）：profile 逐 owner——owners 集 = transcripts
/// owners ∪ memories personal 前缀持有者（scope_of_owner 逆映射）；各
/// owner 聚合 `scope_of_owner(owner)` 库的 user/feedback 素材、各落各库
/// 的 `lt:profile:<库用户段>` 指针件、各写各的 `pf:o:<owner>` 水位；
/// 非 personal（team:）库不成 owner、不归纳。
#[tokio::test]
async fn profile_dual_owner_each_distills_own_library() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // default 库素材（user + feedback 各一）+ transcripts 一行 owner=default
    //（transcript_owners 路径也进 owners 集）
    for (t, body) in [
        (MemoryType::User, "用户偏好：回复一律用中文。"),
        (MemoryType::Feedback, "反馈：迁移步骤要给完整命令。"),
    ] {
        lt.add(new_mem(t, "personal:default", body, MemoryStatus::Active))
            .await
            .unwrap();
    }
    lt.store
        .upsert_transcript(&lingtai_core::model::NewTranscript {
            owner: "default".into(),
            machine: "mac-1".into(),
            project: "p".into(),
            session_id: "s-d".into(),
            agent: "claude-code".into(),
            content: "default 的会话。".into(),
        })
        .await
        .unwrap();
    // bob 库素材（无 transcripts——memories 持有者路径独立成 owner）
    lt.add(new_mem(
        MemoryType::User,
        "personal:bob",
        "bob 的偏好：简洁回答。",
        MemoryStatus::Active,
    ))
    .await
    .unwrap();
    // team 库素材：非 personal，不成 owner
    lt.add(new_mem(
        MemoryType::User,
        "team:proj",
        "团队素材不进个人画像。",
        MemoryStatus::Active,
    ))
    .await
    .unwrap();

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();

    // 聚合报告：default 2 + bob 1（team 不计）；各库各产一件
    assert_eq!(report.memories_scanned, 3, "{report:?}");
    assert_eq!(report.created, 2, "{report:?}");
    // 恰两次 LLM 调用：default 的载荷只含 default 素材、bob 的只含 bob 素材
    let msgs = sent_user_messages(&server).await;
    assert_eq!(msgs.len(), 2, "逐 owner 各一次归纳：{msgs:?}");
    let default_msg = msgs
        .iter()
        .find(|m| m.contains("回复一律用中文"))
        .expect("default 库素材应有一轮归纳");
    assert!(
        default_msg.contains("迁移步骤要给完整命令"),
        "{default_msg}"
    );
    assert!(!default_msg.contains("bob 的偏好"), "{default_msg}");
    let bob_msg = msgs
        .iter()
        .find(|m| m.contains("bob 的偏好"))
        .expect("bob 库素材应有一轮归纳");
    assert!(!bob_msg.contains("回复一律用中文"), "{bob_msg}");
    assert!(
        !msgs.iter().any(|m| m.contains("团队素材")),
        "team 库不成 owner、不归纳"
    );

    // 落点：各库各指针件（scope = scope_of_owner(owner)，source 键取库用户段）
    let default_rows = lt
        .store
        .list_memories(None, None, Some("personal:default"), 10, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.sources.iter().any(|s| *s == profile_source("default")))
        .collect::<Vec<_>>();
    assert_eq!(
        default_rows.len(),
        1,
        "default 库单键画像：{default_rows:?}"
    );
    assert_eq!(default_rows[0].scope, "personal:default");
    // M30: 政策——profile 自动批准（spec §B1，推翻 R-M12-3）
    assert_eq!(default_rows[0].status, MemoryStatus::Active);
    let bob_rows = lt
        .store
        .list_memories(None, None, Some("personal:bob"), 10, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.sources.iter().any(|s| *s == profile_source("bob")))
        .collect::<Vec<_>>();
    assert_eq!(bob_rows.len(), 1, "bob 库单键画像：{bob_rows:?}");
    assert_eq!(bob_rows[0].scope, "personal:bob");
    // M30: 政策——profile 自动批准（spec §B1，推翻 R-M12-3）
    assert_eq!(bob_rows[0].status, MemoryStatus::Active);
    assert_eq!(
        lt.store
            .list_memories(None, None, Some("team:proj"), 10, 0)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| s.starts_with("lt:profile:")))
            .count(),
        0,
        "team 库不得产画像（素材本身保留）"
    );

    // 水位命名空间：pf:o:<owner> 各写各的
    assert!(
        lt.store
            .get_dream_state(&profile_memo_key("default"))
            .await
            .unwrap()
            .is_some(),
        "pf:o:default 在位"
    );
    assert!(
        lt.store
            .get_dream_state(&profile_memo_key("bob"))
            .await
            .unwrap()
            .is_some(),
        "pf:o:bob 在位"
    );
    // 逐 owner 各落一条 dream.profile 事件
    assert_eq!(profile_event_count(&lt).await, 2);
}

/// M18 Task 4（R-M18-4 同款迁移）：旧水位键 `pf:<default_user>` 只对
/// owner=="default" 做一次性迁移（新键缺而旧键在 → 沿用并写新键，旧键
/// 留痕不动）；具名 owner 不吃旧键（从头归纳、水位写本轮值）。
#[tokio::test]
async fn profile_legacy_pf_watermark_migrates_for_default_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // default_user = "hjx"：owner=="default" 聚合 personal:hjx
    for body in ["用户偏好：回复一律用中文。", "反馈：迁移步骤要给完整命令。"]
    {
        lt.add(new_mem(
            MemoryType::User,
            "personal:hjx",
            body,
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
    }
    // bob 库素材 + 一条**旧形状**的 bob 键（不得被迁移读取）
    lt.add(new_mem(
        MemoryType::User,
        "personal:bob",
        "bob 的偏好：简洁回答。",
        MemoryStatus::Active,
    ))
    .await
    .unwrap();
    let legacy_future = "2999-01-01T00:00:00.000000000Z";
    lt.store
        .set_dream_state("pf:hjx", legacy_future)
        .await
        .unwrap();
    lt.store
        .set_dream_state("pf:bob", legacy_future)
        .await
        .unwrap();

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "hjx", true)
        .await
        .unwrap();

    // default owner：迁移水位 >= 输入水位 → 静默跳过（零 LLM、零画像）；
    // bob：不吃旧键 → 正常归纳
    assert_eq!(report.memories_scanned, 1, "{report:?}");
    assert_eq!(report.created, 1, "{report:?}");
    let msgs = sent_user_messages(&server).await;
    assert_eq!(msgs.len(), 1, "只有 bob 触 LLM：{msgs:?}");
    assert!(msgs[0].contains("bob 的偏好"), "{msgs:?}");
    assert!(
        !msgs[0].contains("回复一律用中文"),
        "hjx 库素材被迁移水位静默：{msgs:?}"
    );

    // 迁移落定：新键 pf:o:default = 旧值；旧键 pf:hjx 留痕原值
    assert_eq!(
        lt.store
            .get_dream_state(&profile_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(legacy_future),
        "pf:o:default 沿用旧键值"
    );
    assert_eq!(
        lt.store.get_dream_state("pf:hjx").await.unwrap().as_deref(),
        Some(legacy_future),
        "旧键留痕不动"
    );
    // bob 新键 = 本轮输入水位（非旧键值——具名 owner 无迁移）
    let bob_wm = lt
        .store
        .get_dream_state(&profile_memo_key("bob"))
        .await
        .unwrap()
        .expect("bob 水位写本轮值");
    assert_ne!(bob_wm, legacy_future, "bob 不吃旧键");
    assert!(
        bob_wm.starts_with("20"),
        "本轮水位应为 RFC3339 修改时间：{bob_wm}"
    );
    // hjx 库不得产画像（静默轮）；bob 库一件
    assert!(
        lt.store
            .list_memories(None, None, Some("personal:hjx"), 10, 0)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| s.starts_with("lt:profile:")))
            .count()
            == 0,
        "迁移水位静默：hjx 库无画像"
    );
    assert_eq!(
        lt.store
            .list_memories(None, None, Some("personal:bob"), 10, 0)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| *s == profile_source("bob")))
            .count(),
        1,
        "bob 库单键画像在位"
    );
}
