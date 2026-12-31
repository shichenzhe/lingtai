//! 画像级（profile_pass，M12-TB）行为测试：wiremock 假 chat 与 tempdir 库，
//! 覆盖聚合输入正确性（scope/type/status/排除既有画像件）、产出 active
//! user 型画像（M30 自动批准 + memories.approved 事件；source 键正确）、
//! 幂等（内容不变不更新、版本链不动；输入水位未动整轮安静跳过）、既有
//! 画像的版本链更新（M30：落点沿 `new` 同 active、无新批准事件）、无
//! user+feedback 型记忆时空报告（不触 LLM、不落事件）、LLM 失败分类
//! （宕机 Err / HTTP 5xx / 坏 JSON）、请求形状与 dream.profile 事件；
//! M32（spec §A2）团队画像四测——team owner 入 owners 集、输入边界
//! （派生物/personal 库排除）、子 scope 前缀归并、无 team 记忆零漂移。

use std::sync::Arc;

use lingtai_dream::profile::{PROFILE_SYSTEM_PROMPT, profile_memo_key, profile_source};
use lingtai_dream::{ProfileReport, profile_pass};
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewMemory};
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
        timeout_secs: None,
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
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

/// 聚合面的典型播种：两合格（active user/feedback in personal:default）+
/// 三不合格（类型/scope/状态各一）。scope 不合格例用**非 personal** 的
/// team: 库——M18 Task 4 起 personal 库各有其 owner 轮（跨 personal 库
/// 的隔离见 `profile_dual_owner_each_distills_own_library`），单 owner
/// 聚合内会被排除的是非 personal scope。M32: 团队画像（spec §A2）起
/// team 库自成 owner（team 行为见专项四测）——该行取待审态，兼作其
/// team 轮的状态不合格例（无 active 素材 → 不触 LLM、不产画像，
/// 本组既有断言零漂移）。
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
            // M32: 待审——不进 default 轮（scope）也不产 team:other 画像
            //（状态），既有断言口径不动
            MemoryStatus::Pending,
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
        .list_memories(
            Some(std::slice::from_ref(&MemoryType::User)),
            None,
            None,
            None,
            None,
            100,
            0,
        )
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
        .filter(|(_, kind, actor, _)| {
            kind == lingtai_dream::EVENT_DREAM_PROFILE && actor == "dream"
        })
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

/// 直查 events 表的 dream.profile payload（M32: 团队画像——owner 键
/// 两形态 personal owner / `team:<name>` 的断言面；list_recent_events
/// 不回 payload，与 approved_payloads 同款只读连接）。
fn profile_event_payloads(data_dir: &std::path::Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT payload FROM events WHERE kind = 'dream.profile' ORDER BY id ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .map(|p| serde_json::from_str(&p).unwrap())
        .collect()
}

/// team `<team>`（如 "team:eng"）主 scope 库内 source 精确含
/// `lt:profile:<team>` 的画像行（精确等值 scope 查询——子 scope 库
/// 不落画像件的断言随查询语义自带）。
async fn team_profile_rows(lt: &Lingtai, team: &str) -> Vec<Memory> {
    let source = profile_source(team);
    lt.store
        .list_memories(None, None, Some(&[team.to_string()][..]), None, None, 10, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.sources.contains(&source))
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
    assert_eq!(
        lingtai_memory::events::EVENT_MEMORIES_APPROVED,
        "memories.approved"
    );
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
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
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
/// 的 `lt:profile:<库用户段>` 指针件、各写各的 `pf:o:<owner>` 水位。
/// M32: 团队画像（spec §A2）起 team 库也自成 owner（专项四测覆盖）——
/// 本测试聚焦 personal 双 owner 隔离，team:proj 行取待审态（无 active
/// 素材 → 不触 LLM、不产画像，本测试断言零漂移）。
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
        .upsert_transcript_tristate_timed(
            &lingtai_types::model::NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-d".into(),
                agent: "claude-code".into(),
                content: "default 的会话。".into(),
                untrusted: false,
            },
            None,
        )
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
    // team 库素材：非 personal，不进 default/bob 的载荷。M32 起 team 库
    // 自成 owner——取待审态使其 team 轮无 active 素材（本测试断言不动）
    lt.add(new_mem(
        MemoryType::User,
        "team:proj",
        "团队素材不进个人画像。",
        MemoryStatus::Pending,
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
        // T3-L1：M32 起 team 库自成 owner，本语料取待审态——不归纳的真实
        // 原因是「无 active 素材」（team 轮静默空转），非「不成 owner」
        "team 无 active 素材不归纳"
    );

    // 落点：各库各指针件（scope = scope_of_owner(owner)，source 键取库用户段）
    let default_rows = lt
        .store
        .list_memories(
            None,
            None,
            Some(&["personal:default".to_string()][..]),
            None,
            None,
            10,
            0,
        )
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
        .list_memories(
            None,
            None,
            Some(&["personal:bob".to_string()][..]),
            None,
            None,
            10,
            0,
        )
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
            .list_memories(
                None,
                None,
                Some(&["team:proj".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| s.starts_with("lt:profile:")))
            .count(),
        0,
        // M32: 无 active 素材不产画像（素材本身保留；team 归纳见专项四测）
        "team:proj 待审素材不产画像"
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

// M32: 团队画像（spec §A2）四测——①team owner 入集 + 单键落 team 主库 +
// M30 自动批准；②无 team 记忆零漂移；③输入边界（派生物/personal 库）；
// ④子 scope 前缀归并（R-M32-7）+ 事件 owner 键。

/// ① team 记忆在（team:eng 库 user/feedback active）→ owners 集含
/// "team:eng" → 单轮归纳落 team:eng 主 scope 库：source 键
/// `lt:profile:team:eng`、status Active（M30 自动批准）、
/// memories.approved 事件 pipeline="profile"、水位键 `pf:o:team:eng`、
/// dream.profile 事件 payload owner 键 "team:eng"。
#[tokio::test]
async fn profile_team_owner_distills_team_library() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    for (t, body) in [
        (MemoryType::User, "团队约定：架构评审必须带迁移步骤。"),
        (MemoryType::Feedback, "团队反馈：发布前要跑双后端验证。"),
    ] {
        lt.add(new_mem(t, "team:eng", body, MemoryStatus::Active))
            .await
            .unwrap();
    }
    // 不合格例：episodic 型 / 待审——都不得进 team 画像输入
    let _ = lt
        .add(new_mem(
            MemoryType::Episodic,
            "team:eng",
            "单次会话记录不进画像。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
    let _ = lt
        .add(new_mem(
            MemoryType::User,
            "team:eng",
            "待审团队素材。",
            MemoryStatus::Pending,
        ))
        .await
        .unwrap();

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();

    assert_eq!(report.memories_scanned, 2, "只聚合两合格团队条：{report:?}");
    assert_eq!(report.created, 1);

    // 请求形状：恰一次 LLM 调用、载荷含两合格条、不含不合格条
    let msgs = sent_user_messages(&server).await;
    assert_eq!(msgs.len(), 1, "team:eng 单轮归纳：{msgs:?}");
    let team_payload = &msgs[0];
    assert!(
        team_payload.contains("架构评审必须带迁移步骤"),
        "{team_payload}"
    );
    assert!(team_payload.contains("双后端验证"), "{team_payload}");
    assert!(!team_payload.contains("单次会话记录"), "{team_payload}");
    assert!(!team_payload.contains("待审团队素材"), "{team_payload}");

    // 落点：team:eng 主 scope 库、单键 source、active user 型（M30 自动批准）
    let rows = team_profile_rows(&lt, "team:eng").await;
    assert_eq!(rows.len(), 1, "单键 upsert：{rows:?}");
    let p = &rows[0];
    assert_eq!(p.scope, "team:eng");
    assert_eq!(p.type_, MemoryType::User);
    assert_eq!(p.status, MemoryStatus::Active);
    assert_eq!(p.sources, vec![profile_source("team:eng")]);
    assert_eq!(p.body, "偏好中文回复与简洁代码注释，重视迁移步骤完整性。");
    assert_eq!(p.tags, vec!["偏好".to_string()]);

    // M30 自动批准事件：恰一条、指向画像件、pipeline="profile"
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 1, "新建恰一条 approved 事件");
    assert_eq!(
        payloads[0]["memory_id"], p.id,
        "payload.memory_id 指向画像件"
    );
    assert_eq!(payloads[0]["pipeline"], "profile");

    // dream.profile 事件：owner 键 team 形态 + source 键（additive）
    let events = profile_event_payloads(dir.path());
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["owner"], "team:eng");
    assert_eq!(events[0]["source"], "lt:profile:team:eng");

    // 水位键：team owner 串直接入 owner 命名空间 pf:o:team:<name>
    assert!(
        lt.store
            .get_dream_state(&profile_memo_key("team:eng"))
            .await
            .unwrap()
            .is_some(),
        "pf:o:team:eng 在位"
    );
}

/// ② 无 team 记忆 → owners 集与全链零漂移：不产 `lt:profile:team:*`
/// 画像件、不写 `pf:o:team:*` 水位键、dream.profile payload 无 team:
/// owner 键（personal 路径逐字节不变的又一佐证；既有测试全绿同证）。
#[tokio::test]
async fn profile_no_team_memories_leaves_personal_path_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    for (scope, body) in [
        ("personal:default", "用户偏好：回复一律用中文。"),
        ("personal:bob", "bob 的偏好：简洁回答。"),
    ] {
        lt.add(new_mem(MemoryType::User, scope, body, MemoryStatus::Active))
            .await
            .unwrap();
    }

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.memories_scanned, 2, "{report:?}");
    assert_eq!(report.created, 2, "default + bob 各一件：{report:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);

    // 无任何 team 形态画像件
    assert_eq!(
        lt.store
            .list_memories(None, None, None, None, None, 100, 0)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| s.starts_with("lt:profile:team:")))
            .count(),
        0,
        "无 team 记忆不得产 team 画像件"
    );
    // 无 team 水位键（substr 等值——直查 dream_state 全键面）
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let team_keys: Vec<String> = conn
        .prepare("SELECT key FROM dream_state WHERE substr(key, 1, 10) = 'pf:o:team:'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(team_keys.is_empty(), "无 pf:o:team:* 水位键：{team_keys:?}");
    // dream.profile payload owner 键全为 personal 形态
    let events = profile_event_payloads(dir.path());
    assert_eq!(events.len(), 2);
    for p in &events {
        let owner = p["owner"].as_str().unwrap();
        assert!(!owner.starts_with("team:"), "无 team owner 键：{p}");
    }
}

/// ③ 输入边界：既有画像件（`lt:profile:` 派生物）不进归纳（自我引用
/// 漂移防线，同 personal 口径）；成员 personal 库（personal:carol 的
/// user 记忆）不进 team 画像（spec §A2 隐私边界：跨库聚合递延——
/// carol 自轮各自归纳）；既有件走版本链 update（同 id、落点 active、
/// 无新批准事件）。
#[tokio::test]
async fn profile_team_input_excludes_derived_and_personal_libraries() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 既有团队画像（v1，source 键 lt:profile:team:eng——派生物不作素材，
    // 但保 team:eng 在 owners 集——画像件本身也是持有者）
    let v1 = lt
        .add(NewMemory {
            type_: MemoryType::User,
            scope: "team:eng".into(),
            title: None,
            body: "旧团队画像：只记录了早期约定。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![profile_source("team:eng")],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    // 合格团队素材 + 成员 personal 库素材（不得进 team 画像）
    let _ = lt
        .add(new_mem(
            MemoryType::User,
            "team:eng",
            "团队约定：架构评审必须带迁移步骤。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();
    let _ = lt
        .add(new_mem(
            MemoryType::User,
            "personal:carol",
            "carol 的偏好：简洁回答。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();

    // team:eng 归纳 1 条素材（派生物排除）+ carol 自轮 1 条
    assert_eq!(report.memories_scanned, 2, "{report:?}");
    assert_eq!(report.updated, 1, "既有件版本链更新：{report:?}");
    assert_eq!(report.created, 1, "carol 新建：{report:?}");

    // team 载荷：只含团队素材——派生物与 personal 库素材均排除
    let msgs = sent_user_messages(&server).await;
    assert_eq!(msgs.len(), 2, "team:eng + carol 各一轮：{msgs:?}");
    let team_msg = msgs
        .iter()
        .find(|m| m.contains("架构评审"))
        .expect("team:eng 库素材应有一轮归纳");
    assert!(
        !team_msg.contains("旧团队画像"),
        "lt:profile: 派生物不得进输入：{team_msg}"
    );
    assert!(
        !team_msg.contains("carol 的偏好"),
        "personal 库不进 team 画像：{team_msg}"
    );

    // 版本链 update：同 id、落点沿 new 同 active
    let rows = team_profile_rows(&lt, "team:eng").await;
    assert_eq!(rows.len(), 1, "单键 upsert 不另起新行：{rows:?}");
    assert_eq!(rows[0].id, v1.id, "存在则同 id 更新");
    assert_eq!(rows[0].status, MemoryStatus::Active);
    assert_eq!(
        rows[0].body,
        "偏好中文回复与简洁代码注释，重视迁移步骤完整性。"
    );
    // carol 自轮画像落本人库（personal 路径不受 team 扩展扰动）
    assert_eq!(
        lt.store
            .list_memories(
                None,
                None,
                Some(&["personal:carol".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| *s == profile_source("carol")))
            .count(),
        1,
        "carol 库单键画像在位"
    );
    // update 分支不另落批准事件（approved 仅 carol 新建一条）
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 1, "team update 不落 memories.approved");
}

/// ④ 子 scope 归并（R-M32-7）：team:eng:proj 子库的 user/feedback 素材
/// 归入 team:eng 画像（前缀聚合），画像件落 team 主 scope、不落子 scope；
/// 同名前缀异 team（team:engx）不混入（前两段归属）；事件 owner 键
/// "team:eng"。
#[tokio::test]
async fn profile_team_subscopes_aggregate_into_team_owner() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    for (scope, t, body) in [
        (
            "team:eng",
            MemoryType::User,
            "主库素材：架构评审带迁移步骤。",
        ),
        (
            "team:eng:proj",
            MemoryType::User,
            "子库素材：API 错误码要文档化。",
        ),
        (
            "team:eng:proj",
            MemoryType::Feedback,
            "子库反馈：发布前跑双后端验证。",
        ),
    ] {
        lt.add(new_mem(t, scope, body, MemoryStatus::Active))
            .await
            .unwrap();
    }
    // 同名前缀异 team：team:engx 独立成 owner（首两段归属），素材不混入
    let _ = lt
        .add(new_mem(
            MemoryType::User,
            "team:engx",
            "异 team 素材。",
            MemoryStatus::Active,
        ))
        .await
        .unwrap();

    let (server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();

    // team:eng 聚合 3（主库 1 + 子库 2）+ team:engx 1
    assert_eq!(report.memories_scanned, 4, "{report:?}");
    assert_eq!(report.created, 2, "{report:?}");

    let msgs = sent_user_messages(&server).await;
    assert_eq!(msgs.len(), 2, "team:eng + team:engx 各一轮：{msgs:?}");
    let team_msg = msgs
        .iter()
        .find(|m| m.contains("架构评审"))
        .expect("team:eng 应有一轮归纳");
    assert!(team_msg.contains("API 错误码"), "子库素材归入：{team_msg}");
    assert!(team_msg.contains("双后端验证"), "子库反馈归入：{team_msg}");
    assert!(
        !team_msg.contains("异 team 素材"),
        "同名前缀异 team 不混入：{team_msg}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("异 team 素材")),
        "team:engx 自轮归纳：{msgs:?}"
    );

    // 画像件落 team 主 scope（不落子 scope）；各 team 单键
    let rows = team_profile_rows(&lt, "team:eng").await;
    assert_eq!(rows.len(), 1, "team:eng 单键画像：{rows:?}");
    assert_eq!(rows[0].scope, "team:eng");
    assert_eq!(rows[0].sources, vec![profile_source("team:eng")]);
    assert_eq!(
        lt.store
            .list_memories(
                None,
                None,
                Some(&["team:eng:proj".to_string()][..]),
                None,
                None,
                10,
                0
            )
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.sources.iter().any(|s| s.starts_with("lt:profile:")))
            .count(),
        0,
        "子 scope 库不落画像件"
    );
    assert_eq!(
        team_profile_rows(&lt, "team:engx").await.len(),
        1,
        "team:engx 自库单键画像"
    );

    // 事件 owner 键：两 team 形态各落一条、source 键随 owner
    let events = profile_event_payloads(dir.path());
    let owners: Vec<&str> = events
        .iter()
        .map(|p| p["owner"].as_str().unwrap())
        .collect();
    assert!(owners.contains(&"team:eng"), "{owners:?}");
    assert!(owners.contains(&"team:engx"), "{owners:?}");
    assert_eq!(
        events.iter().find(|p| p["owner"] == "team:eng").unwrap()["source"],
        "lt:profile:team:eng"
    );
}

/// 把一条已有记忆置顶：照旧行重建待写入形态，只把置顶位置真。
async fn pin(lt: &Lingtai, m: &Memory) {
    lt.update(
        &m.id,
        &NewMemory {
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
        },
        "human:hjx",
        "pin",
    )
    .await
    .unwrap();
}

/// 画像行被置顶后，画像轮的 upsert 不冲掉置顶位（正文照常更新）。
#[tokio::test]
async fn profile_update_keeps_pinned() {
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
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    pin(&lt, &v1).await;

    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.updated, 1, "{report:?}");
    let rows = profile_rows(&lt).await;
    assert_eq!(rows.len(), 1, "单键 upsert：不另起新行");
    assert_eq!(rows[0].id, v1.id);
    assert!(rows[0].pinned, "置顶位跨画像更新保留");
    assert_eq!(
        rows[0].body,
        "偏好中文回复与简洁代码注释，重视迁移步骤完整性。"
    );
}

/// 库里 sources 精确含 `key` 的行（任意 scope，id 升序）。
async fn rows_with_key(lt: &Lingtai, key: &str) -> Vec<Memory> {
    lt.store
        .list_memories(None, None, None, None, None, 100, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.sources.iter().any(|s| s == key))
        .collect()
}

/// 假 chat 回的那份画像正文（`PROFILE_JSON` 的 `profile` 字段）。
fn profile_body() -> String {
    serde_json::from_str::<serde_json::Value>(PROFILE_JSON).unwrap()["profile"]
        .as_str()
        .unwrap()
        .to_string()
}

/// 画像件探测绑定本人库：别库里的同键行（2026-12-19 之前经写面造出
/// 的存量伪造行）不当锚——default 的归纳产物落在自己的库，伪造行的
/// scope、正文、状态、modified_at 原样。改前：首见的伪造行被当作既有
/// 画像件「更新」——default 的画像正文被写进 mallory 的行。
#[tokio::test]
async fn profile_probe_binds_to_own_library_and_ignores_forged_row_in_other_scope() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let mut m = new_mem(
        MemoryType::User,
        "personal:mallory",
        "伪造的 default 画像，正文不该被改写。",
        MemoryStatus::Active,
    );
    m.sources = vec![profile_source("default")];
    let forged = lt.store.add_memory(&m).await.unwrap();
    seed_mixture(&lt).await;

    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(
        (report.created, report.updated),
        (2, 0),
        "default 与 mallory 各在自己的库新建画像件，没有行被更新"
    );

    let mine = rows_with_key(&lt, &profile_source("default")).await;
    assert_eq!(mine.len(), 2, "default 的画像件 + mallory 的伪造行");
    let own = mine
        .iter()
        .find(|m| m.scope == "personal:default")
        .expect("default 库里有了自己的画像件");
    assert_eq!(own.body, profile_body());
    assert_eq!(own.status, MemoryStatus::Active);
    let got = lt
        .store
        .get_memory_quiet(&forged.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.scope, "personal:mallory");
    assert_eq!(got.body, "伪造的 default 画像，正文不该被改写。");
    assert_eq!(got.status, MemoryStatus::Active);
    assert_eq!(got.modified_at, forged.modified_at, "伪造行原样");
}

/// 第二轮换的画像：`profile` 正文与 `PROFILE_JSON` 不同。
const PROFILE_JSON_CHANGED: &str =
    "{\"profile\":\"偏好详尽的代码注释与完整的事故复盘，重视可回滚。\",\"tags\":[\"偏好\"]}";

/// 归档的画像件不更新、不复活、不调 LLM、不中止整轮：alice 归档了自己
/// 的画像件之后输入再变——她这一轮计 `skipped_archived`、水位推进、不
/// 调 LLM；排在后面的 bob 同轮照常更新。改前：alice 的 `lt.update` 撞
/// 归档守卫报错，单 `?` 中止整轮，bob 饿死，下一轮重演。
#[tokio::test]
async fn profile_archived_row_skips_without_llm_and_does_not_starve_later_owners() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    for (scope, body) in [
        ("personal:alice", "alice 的偏好甲。"),
        ("personal:bob", "bob 的偏好甲。"),
    ] {
        lt.add(new_mem(MemoryType::User, scope, body, MemoryStatus::Active))
            .await
            .unwrap();
    }
    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.created, 2, "两位 owner 各自建了画像件");

    // alice 归档自己的画像件；之后两边的输入都再变
    let alice_profile = rows_with_key(&lt, &profile_source("alice")).await.remove(0);
    lt.set_status(
        &alice_profile.id,
        MemoryStatus::Archived,
        "alice",
        "不再需要画像",
        None,
    )
    .await
    .unwrap();
    // 归档本身会刷 modified_at——「原样」以归档后的行为基线
    let alice_archived = lt
        .store
        .get_memory_quiet(&alice_profile.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alice_archived.status, MemoryStatus::Archived);
    for (scope, body) in [
        ("personal:alice", "alice 的偏好乙。"),
        ("personal:bob", "bob 的偏好乙。"),
    ] {
        lt.add(new_mem(MemoryType::User, scope, body, MemoryStatus::Active))
            .await
            .unwrap();
    }

    // 第二轮换一份画像：内容变了才走更新分支（内容未变先短路，走不到
    // 归档守卫）
    let (server, chat) = chat_returning(PROFILE_JSON_CHANGED).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.skipped_archived, 1, "{report:?}");
    assert_eq!(report.updated, 1, "排在 alice 后面的 bob 照常更新");
    // alice 的这一轮没有调 LLM：本轮唯一的请求是 bob 的
    let sent = sent_user_messages(&server).await;
    assert_eq!(sent.len(), 1, "本轮只有 bob 的一次调用");
    assert!(sent[0].contains("bob 的偏好乙"));
    assert!(!sent[0].contains("alice 的偏好乙"));
    // 归档行原样
    let got = lt
        .store
        .get_memory_quiet(&alice_profile.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(got.body, alice_archived.body);
    assert_eq!(got.modified_at, alice_archived.modified_at, "归档行原样");
    // 跳过进事件
    let alice_last = profile_event_payloads(dir.path())
        .into_iter()
        .rfind(|p| p["owner"] == "alice")
        .expect("alice 落了事件");
    assert_eq!(alice_last["skipped_archived"], 1);

    // 下一轮安静（水位已推进）
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report, ProfileReport::default(), "{report:?}");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "安静轮零调用"
    );
}

/// 同库既有归档行又有未归档行（存量重复键）：更新落在未归档的那条
/// （id 序在后），归档行不被碰。改前：首见的归档行被拿去 `lt.update` →
/// 报错中止整轮。
#[tokio::test]
async fn profile_update_targets_non_archived_row_and_leaves_archived_row_alone() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let mut m = new_mem(
        MemoryType::User,
        "personal:default",
        "归档的旧画像，不该被改写。",
        MemoryStatus::Archived,
    );
    m.sources = vec![profile_source("default")];
    let archived = lt.store.add_memory(&m).await.unwrap();
    // 2ms 间隔钉死 id 序 = 生成序（同一毫秒内的 ULID 先后不定）
    std::thread::sleep(std::time::Duration::from_millis(2));
    let mut m = new_mem(
        MemoryType::User,
        "personal:default",
        "在用的旧画像。",
        MemoryStatus::Active,
    );
    m.sources = vec![profile_source("default")];
    let active = lt.store.add_memory(&m).await.unwrap();
    seed_mixture(&lt).await;

    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(
        (report.updated, report.created, report.skipped_archived),
        (1, 0, 0),
        "{report:?}"
    );
    let got = lt
        .store
        .get_memory_quiet(&active.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.status.clone(), got.body.as_str()),
        (MemoryStatus::Active, profile_body().as_str())
    );
    let got = lt
        .store
        .get_memory_quiet(&archived.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.status, MemoryStatus::Archived);
    assert_eq!(got.body, "归档的旧画像，不该被改写。");
    assert_eq!(got.modified_at, archived.modified_at, "归档行原样");
}
