//! M11 Task A（R-M11-1）：dream 五级 LLM 管道的敏感信息双重过滤测试。
//!
//! - **输入侧**：送 LLM 的 user 内容（transcript content / 记忆 title+body）
//!   含凭据时替换为 `[REDACTED:<类>]`，凭据原文不进请求体；
//! - **产出侧**：encode/upgrade 产出的 memory body 入库前再过一遍；
//! - **关态**（`redact = false`）：直通——LLM 请求体与产出的 body 原样；
//! - **报告**：`redacted` 计数 = 输入侧 + 产出侧命中总和；事件 payload 同步。

use std::sync::Arc;

use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewTranscript};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn chat_cfg(base: &str) -> ChatCfg {
    ChatCfg {
        base_url: base.to_string(),
        model: "test-chat-model".to_string(),
        api_key: None,
        enable_thinking: None,
    }
}

/// 假 chat：恒回 `assistant_content`（请求体经 `server.received_requests`
/// 事后捕获断言）。
async fn chat_returning(assistant_content: &'static str) -> (MockServer, ChatClient) {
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

/// 最近一次 chat 请求的 user 内容原文（messages[1].content）。
async fn last_chat_user(server: &MockServer) -> String {
    let reqs = server.received_requests().await.expect("captured requests");
    let body: serde_json::Value = reqs.last().unwrap().body_json().expect("json body");
    body["messages"][1]["content"].as_str().unwrap().to_string()
}

async fn upsert_transcript(lt: &Lingtai, session: &str, content: &str) {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: session.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap();
}

/// 含各模式凭据的样本 transcript。
const SECRET_CONTENT: &str = "部署时用了 postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_test \
     和 api key sk-abcdefghijklmnop1234，还有 password=hunter2";

/// encode：输入侧+产出侧双重过滤 + 报告计数 + 关态直通（R-M11-1）。
#[tokio::test]
async fn encode_redacts_input_and_output_and_counts() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert_transcript(
        &lt,
        "s1",
        &format!("{SECRET_CONTENT}。请记住这些配置。内容要超过十个字符。"),
    )
    .await;
    // LLM 产出回显一个新凭据（产出侧第二道网）
    let (server, chat) = chat_returning(
        r#"[{"title":"部署配置","body":"生产凭据是 AKIAIOSFODNN7EXAMPLE，已记录。"}]"#,
    )
    .await;

    // 开态：请求体无凭据原文、有标记；产出 body 已脱敏；报告计数 > 0
    let rep = lingtai_dream::encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        true,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert!(rep.redacted > 0, "开态必须计到脱敏命中：{rep:?}");
    let body = last_chat_user(&server).await;
    assert!(
        !body.contains("sk-abcdefghijklmnop1234"),
        "请求体不得含 api key 原文"
    );
    assert!(
        !body.contains("postgres://lingtai:lingtai@"),
        "请求体不得含连接串原文"
    );
    assert!(!body.contains("hunter2"), "请求体不得含 password 原文");
    assert!(body.contains("[REDACTED:api_key"), "请求体应含标记：{body}");
    assert!(body.contains("[REDACTED:conn_string"));
    assert!(body.contains("[REDACTED:password"));

    let mems = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    assert!(
        mems[0].body.contains("[REDACTED:aws_key"),
        "产出 body 须脱敏：{}",
        mems[0].body
    );
    assert!(!mems[0].body.contains("AKIAIOSFODNN7EXAMPLE"));
    // 输入侧 + 产出侧都计入同一 redacted 字段（≥4：连接串+api key+password+AKIA）
    assert!(rep.redacted >= 4, "{rep:?}");
}

/// encode 关态：直通——请求体含原文、产出 body 原样、redacted = 0。
#[tokio::test]
async fn encode_redact_off_passes_through() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert_transcript(
        &lt,
        "s1",
        &format!("{SECRET_CONTENT}。请记住这些配置。内容要超过十个字符。"),
    )
    .await;
    let (server, chat) = chat_returning(
        r#"[{"title":"部署配置","body":"生产凭据是 AKIAIOSFODNN7EXAMPLE，已记录。"}]"#,
    )
    .await;

    let rep = lingtai_dream::encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert_eq!(rep.redacted, 0, "关态零计数");
    let body = last_chat_user(&server).await;
    assert!(body.contains("sk-abcdefghijklmnop1234"), "关态请求体直通");
    assert!(body.contains("hunter2"));
    let mems = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    assert!(
        mems[0].body.contains("AKIAIOSFODNN7EXAMPLE"),
        "关态产出直通"
    );
}

/// audit：memory title/body 与 transcript content 送 LLM 前脱敏。
#[tokio::test]
async fn audit_redacts_memory_and_transcript_input() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 造一条 active episodic（sources 指向 transcript）
    let m = lingtai_types::model::NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("连接串记录".into()),
        body: format!("部署用 {SECRET_CONTENT} 完成。"),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    };
    let mem = lt.add(m).await.unwrap();
    let t = NewTranscript {
        owner: "default".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: "s1".into(),
        agent: "claude-code".into(),
        content: format!(
            "日志：token ghp_16C7e42F292c6912E7710c838347Ae178B4a 泄露。{SECRET_CONTENT}"
        ),
        untrusted: false,
    };
    let tr = lt
        .store
        .upsert_transcript_tristate_timed(&t, None)
        .await
        .unwrap()
        .record;
    // sources 换成 transcript 指针
    let updated = lingtai_types::model::NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("连接串记录".into()),
        body: format!("部署用 {SECRET_CONTENT} 完成。"),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:t:mac1:2026-11-18:{}", tr.id)],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    };
    lt.update(&mem.id, &updated, "test", "wire sources")
        .await
        .unwrap();

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"流水支持"}"#).await;
    let rep = lingtai_dream::audit_pass(Arc::clone(&lt), &chat, "default", 10, true, None)
        .await
        .unwrap();
    assert_eq!(rep.checked, 1);
    assert!(rep.redacted > 0, "开态必须计到：{rep:?}");
    let body = last_chat_user(&server).await;
    assert!(
        !body.contains("ghp_16C7e42F292c6912E7710c838347Ae178B4a"),
        "transcript 凭据不得进请求"
    );
    assert!(
        !body.contains("sk-abcdefghijklmnop1234"),
        "memory body 凭据不得进请求"
    );
    assert!(body.contains("[REDACTED:github_token"));
    assert!(body.contains("[REDACTED:conn_string"));
}

/// upgrade：簇成员 title/body 送 LLM 前脱敏；提议 body 产出侧脱敏。
#[tokio::test]
async fn upgrade_redacts_cluster_input_and_proposal_body() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    // 两条跨 session 的相似 active episodic（正文含凭据），向量近邻成簇
    for (i, s) in ["s1", "s2"].iter().enumerate() {
        let t = NewTranscript {
            owner: "default".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: (*s).into(),
            agent: "claude-code".into(),
            content: "内容".into(),
            untrusted: false,
        };
        let tr = lt
            .store
            .upsert_transcript_tristate_timed(&t, None)
            .await
            .unwrap()
            .record;
        let m = lingtai_types::model::NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(format!("连接池经验{i}")),
            body: format!("数据库连接池配置 {SECRET_CONTENT}，编号{i} 各不同。"),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac1:2026-11-18:{}", tr.id)],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        };
        let mem = lt.add(m).await.unwrap();
        lt.store
            .upsert_vector(&mem.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
    }
    // LLM 回显一个新凭据进提议 body
    let (server, chat) = chat_returning(
        r#"{"upgrade":true,"title":"连接池规则","body":"统一用 pgbouncer，密钥 glpat-AbCdEfGhIjKlMnOpQrSt 已记录。"}"#,
    )
    .await;

    let rep = lingtai_dream::upgrade_pass(Arc::clone(&lt), &chat, 10, true)
        .await
        .unwrap();
    assert_eq!(rep.proposals_created, 1, "{rep:?}");
    assert!(rep.redacted > 0, "{rep:?}");
    let body = last_chat_user(&server).await;
    assert!(
        !body.contains("sk-abcdefghijklmnop1234"),
        "簇成员凭据不得进请求"
    );
    assert!(body.contains("[REDACTED:api_key"));

    // 提议（semantic）body 已脱敏；原件 episodic 保持 2 条
    let all = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    let semantic: Vec<_> = all
        .iter()
        .filter(|m| m.type_ == MemoryType::Semantic)
        .collect();
    assert_eq!(semantic.len(), 1);
    assert!(
        semantic[0].body.contains("[REDACTED:gitlab_token"),
        "提议 body 须脱敏：{}",
        semantic[0].body
    );
    assert!(!semantic[0].body.contains("glpat-AbCdEfGhIjKlMnOpQrSt"));
}

/// merge：近邻对 title/body 送 LLM 前脱敏（merge 无产出 body，仅输入侧）。
#[tokio::test]
async fn merge_redacts_pair_input() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    for i in 0..2 {
        let m = lingtai_types::model::NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(format!("重复经验{i}")),
            body: format!("数据库连接池配置 {SECRET_CONTENT}，编号{i} 各不同。"),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        };
        let mem = lt.add(m).await.unwrap();
        lt.store
            .upsert_vector(&mem.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
    }
    let (server, chat) = chat_returning(r#"{"equivalent":true,"reason":"同一条经验"}"#).await;

    let rep = lingtai_dream::merge_pass(Arc::clone(&lt), &chat, 10, true)
        .await
        .unwrap();
    assert_eq!(rep.pairs_scanned, 1, "{rep:?}");
    assert!(rep.redacted > 0, "{rep:?}");
    let body = last_chat_user(&server).await;
    assert!(
        !body.contains("postgres://lingtai:lingtai@"),
        "对成员凭据不得进请求"
    );
    assert!(body.contains("[REDACTED:conn_string"));
    assert!(body.contains("[REDACTED:password"));
}

// ---- B 批收编：产出侧补漏（①title / ②reason 字符串） ----

/// B①：encode 产出侧 title 过滤——LLM 在标题里回显凭据时，入库标题
/// 替换为标记，报告计数包含 title 命中。
#[tokio::test]
async fn encode_redacts_output_title() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    upsert_transcript(&lt, "s1", "讨论了生产环境的部署方式，需要记住结论。").await;
    let (_server, chat) = chat_returning(
        r#"[{"title":"密钥 sk-abcdefghijklmnop1234 已记录","body":"生产凭据管理方式确定，集中存放并定期轮换。"}]"#,
    )
    .await;

    let rep = lingtai_dream::encode_pass(
        Arc::clone(&lt),
        &chat,
        &chat,
        "default",
        20,
        true,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(rep.memories_created, 1);
    assert!(rep.redacted >= 1, "title 命中计入报告：{rep:?}");
    let mems = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    assert_eq!(mems.len(), 1);
    let title = mems[0].title.as_deref().expect("title 在场");
    assert!(
        title.contains("[REDACTED:api_key"),
        "产出 title 须脱敏：{title}"
    );
    assert!(!title.contains("sk-abcdefghijklmnop1234"));
    assert!(
        !mems[0].body.contains("sk-abcdefghijklmnop1234"),
        "body 无凭据不受影响：{}",
        mems[0].body
    );
}

/// B①：upgrade 产出侧 title 过滤——提议标题回显凭据时入库前替换。
#[tokio::test]
async fn upgrade_redacts_proposal_title() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    for (i, s) in ["s1", "s2"].iter().enumerate() {
        let t = NewTranscript {
            owner: "default".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: (*s).into(),
            agent: "claude-code".into(),
            content: "内容".into(),
            untrusted: false,
        };
        let tr = lt
            .store
            .upsert_transcript_tristate_timed(&t, None)
            .await
            .unwrap()
            .record;
        let m = lingtai_types::model::NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(format!("连接池经验{i}")),
            body: format!("数据库连接池要预热，编号{i} 各不同，正文长度足够。"),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac1:2026-11-18:{}", tr.id)],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        };
        let mem = lt.add(m).await.unwrap();
        lt.store
            .upsert_vector(&mem.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
    }
    let (_server, chat) = chat_returning(
        r#"{"upgrade":true,"title":"轮换密钥 xoxb-1234567890abcdefABCDEF 的事","body":"连接池配置统一由平台侧管理，变更需要走审批流程。"}"#,
    )
    .await;

    let rep = lingtai_dream::upgrade_pass(Arc::clone(&lt), &chat, 10, true)
        .await
        .unwrap();
    assert_eq!(rep.proposals_created, 1, "{rep:?}");
    assert!(rep.redacted >= 1, "title 命中计入报告：{rep:?}");
    let all = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await
        .unwrap();
    let semantic: Vec<_> = all
        .iter()
        .filter(|m| m.type_ == MemoryType::Semantic)
        .collect();
    assert_eq!(semantic.len(), 1);
    let title = semantic[0].title.as_deref().expect("提议 title 在场");
    assert!(
        title.contains("[REDACTED:slack_token"),
        "提议 title 须脱敏：{title}"
    );
    assert!(!title.contains("xoxb-1234567890abcdefABCDEF"));
}

/// B②：audit 的 correction 过滤（M30 三分支仲裁后 LLM 产物的落库面）——
/// LLM 修正表述回显凭据时，新代旧新条 body 替换为标记、报告计数包含
/// correction 命中；关态直通对照。
#[tokio::test]
async fn audit_redacts_correction_in_new_entry_body() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let t = NewTranscript {
        owner: "default".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: "s1".into(),
        agent: "claude-code".into(),
        content: "流水内容：部署完成，配置无误。".into(),
        untrusted: false,
    };
    let tr = lt
        .store
        .upsert_transcript_tristate_timed(&t, None)
        .await
        .unwrap()
        .record;
    let m = lingtai_types::model::NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("部署结论".into()),
        body: "部署采用蓝绿方式完成，结论与流水一致，正文足够长。".into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:t:mac1:2026-11-18:{}", tr.id)],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    };
    let mem = lt.add(m).await.unwrap();
    let (_server, chat) = chat_returning(
        r#"{"verdict":"contradictory","reason":"部署方式有误","correction":"部署用 gh=piece 完成，token ghp_16C7e42F292c6912E7710c838347Ae178B4a 已泄露"}"#,
    )
    .await;

    let rep = lingtai_dream::audit_pass(Arc::clone(&lt), &chat, "default", 10, true, None)
        .await
        .unwrap();
    assert_eq!(rep.superseded, 1, "{rep:?}");
    assert!(rep.redacted >= 1, "correction 命中计入报告：{rep:?}");
    // M30 分支①：旧条归档（superseded by 落款），新条是唯一 active
    assert_eq!(
        lt.store.get_memory(&mem.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived
    );
    let active = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Active), None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(active.len(), 1, "新代旧：新条是唯一 active");
    let new_body = &active[0].body;
    assert!(
        new_body.contains("[REDACTED:github_token"),
        "新条 body 须脱敏：{new_body}"
    );
    assert!(!new_body.contains("ghp_16C7e42F292c6912E7710c838347Ae178B4a"));
}

/// B②：merge 的 near_miss reason 过滤——LLM 依据回显凭据时，dream.merge
/// 事件 payload 的 near_miss_pairs[].reason 替换为标记。
#[tokio::test]
async fn merge_redacts_near_miss_reason_in_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    for i in 0..2 {
        let m = lingtai_types::model::NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(format!("相邻经验{i}")),
            body: format!("缓存策略讨论记录编号{i}，细节各有侧重，正文足够长。"),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        };
        let mem = lt.add(m).await.unwrap();
        lt.store
            .upsert_vector(&mem.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
    }
    let (_server, chat) = chat_returning(
        r#"{"equivalent":false,"reason":"细节互补；不过 sk-abcdefghijklmnop1234 出现在其中一条"}"#,
    )
    .await;

    let rep = lingtai_dream::merge_pass(Arc::clone(&lt), &chat, 10, true)
        .await
        .unwrap();
    assert_eq!(rep.near_misses, 1, "{rep:?}");
    assert!(rep.redacted >= 1, "reason 命中计入报告：{rep:?}");
    let payloads = lt
        .store
        .latest_event_payloads(&[lingtai_dream::EVENT_DREAM_MERGE.to_string()])
        .await
        .unwrap();
    let payload = payloads[0].1.as_ref().expect("dream.merge 事件在场");
    let reason = payload["near_miss_pairs"][0]["reason"]
        .as_str()
        .expect("near_miss reason 在场");
    assert!(
        reason.contains("[REDACTED:api_key"),
        "事件 reason 须脱敏：{reason}"
    );
    assert!(!reason.contains("sk-abcdefghijklmnop1234"));
}
