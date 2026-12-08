//! 质量分层审计（quality_pass）行为测试（spec 2026-12-08-quality-audit）：
//! wiremock 假 chat 与 tempdir 库——五层抽样计数、三布尔聚合、事件
//! payload 形状与稳态安静（sample=0 / 空库不落事件）、坏 JSON 计数
//! 跳过、整轮不可达 Err、请求形状抽样锁（system prompt 逐字 + user
//! JSON 键）。

use std::sync::Arc;

use lingtai_dream::quality::QUALITY_SYSTEM_PROMPT;
use lingtai_dream::quality_pass;
use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORY_EXPOSED;
use lingtai_types::model::{MemoryType, NewMemory};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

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

fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

async fn add_active(lt: &Lingtai, type_: MemoryType, body: &str) {
    lt.add(NewMemory {
        type_,
        scope: "personal:hjx".into(),
        title: Some("质量审计种子".into()),
        body: body.into(),
        confidence: 0.7,
        status: lingtai_types::model::MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
    })
    .await
    .unwrap();
}

async fn quality_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind("dream.quality", 10)
        .await
        .unwrap()
}

/// 全维度命中：两条 semantic 全 stale + 一条 procedural 全 false——
/// 三布尔按层聚合、事件恰一条、payload 形状（strata 逐层 + sample_per）。
#[tokio::test]
async fn aggregates_three_flags_per_stratum_and_appends_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    add_active(&lt, MemoryType::Semantic, "项目用 pnpm 而非 npm 管依赖").await;
    add_active(&lt, MemoryType::Semantic, "部署前置：先起数据库再起服务").await;
    add_active(&lt, MemoryType::Procedural, "发布流程：先跑测试再打标签").await;
    let (_srv, chat) = chat_returning(
        r#"{"stale": true, "misleading": false, "trivial": false, "reason": "版本已过时"}"#,
    )
    .await;

    let rep = quality_pass(Arc::clone(&lt), &chat, 5, false)
        .await
        .unwrap();
    assert_eq!(rep.total_sampled(), 3);
    let sem = rep.strata.iter().find(|(t, _)| *t == "semantic").unwrap();
    assert_eq!(sem.1.sampled, 2);
    assert_eq!(sem.1.stale, 2, "两条 semantic 全 stale");
    assert_eq!(sem.1.misleading, 0);
    let proc = rep.strata.iter().find(|(t, _)| *t == "procedural").unwrap();
    assert_eq!(proc.1.sampled, 1);
    assert_eq!(proc.1.stale, 1, "同一假响应复用于所有层所有条");

    let evs = quality_events(&lt).await;
    assert_eq!(evs.len(), 1, "一轮恰一条聚合事件");
    let p = &evs[0].payload;
    assert_eq!(p["sample_per"], 5);
    assert_eq!(p["strata"]["semantic"]["sampled"], 2);
    assert_eq!(p["strata"]["semantic"]["stale"], 2);
    assert_eq!(p["strata"]["procedural"]["sampled"], 1);
    assert!(
        p["strata"]["user"]["sampled"].as_u64().is_some(),
        "空层也在位（零读数）"
    );
}

/// 稳态安静两态：sample=0 整级关（空报告零事件）；空库有 sample 也不落。
#[tokio::test]
async fn sample_zero_and_empty_store_are_silent() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (_srv, chat) = chat_returning(r#"{"stale": false}"#).await;

    let rep = quality_pass(Arc::clone(&lt), &chat, 0, false)
        .await
        .unwrap();
    assert_eq!(rep.total_sampled(), 0);
    assert!(quality_events(&lt).await.is_empty(), "sample=0 不落事件");

    let rep = quality_pass(Arc::clone(&lt), &chat, 5, false)
        .await
        .unwrap();
    assert_eq!(rep.total_sampled(), 0, "空库各层零样本");
    assert_eq!(rep.strata.len(), 5, "空库五层在位（各自零读数）");
    assert!(quality_events(&lt).await.is_empty(), "无样本轮不落事件");
}

/// 混合失败面：坏 JSON 与好 JSON 并存 → parse_fail 计数、好条照常聚合。
#[tokio::test]
async fn bad_json_counts_parse_fail_and_good_rows_aggregate() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    add_active(&lt, MemoryType::Episodic, "上次部署踩坑：连接池打满").await;
    // 顺序随机化不可依赖——两轮独立调用分别打坏/好响应，计数各归其位
    let (_srv_bad, chat_bad) = chat_returning("这不是 JSON").await;
    let rep = quality_pass(Arc::clone(&lt), &chat_bad, 5, false)
        .await
        .unwrap();
    let epi = rep.strata.iter().find(|(t, _)| *t == "episodic").unwrap();
    assert_eq!(epi.1.sampled, 1);
    assert_eq!(epi.1.skipped_parse_fail, 1, "坏 JSON 计 parse_fail");
    assert_eq!(epi.1.stale, 0, "读数不掺假");

    let (_srv_good, chat_good) =
        chat_returning(r#"{"stale": false, "misleading": true, "reason": "以偏概全"}"#).await;
    let rep = quality_pass(Arc::clone(&lt), &chat_good, 5, false)
        .await
        .unwrap();
    let epi = rep.strata.iter().find(|(t, _)| *t == "episodic").unwrap();
    assert_eq!(epi.1.misleading, 1, "好条照常聚合");
    assert_eq!(quality_events(&lt).await.len(), 2, "两轮各一条事件");
}

/// 整轮不可达：dead chat → Err（无事件；下轮重新独立抽样）。
#[tokio::test]
async fn unreachable_chat_errors_whole_round() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    add_active(&lt, MemoryType::Semantic, "不可达轮种子记忆正文").await;
    let chat = dead_chat();
    assert!(
        quality_pass(Arc::clone(&lt), &chat, 5, false)
            .await
            .is_err()
    );
    assert!(quality_events(&lt).await.is_empty(), "不可达轮不落事件");
}

/// 请求形状抽样锁：system prompt 逐字 + user JSON 键（type/title/body）。
#[tokio::test]
async fn request_shape_carries_prompt_and_memory_json() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    add_active(&lt, MemoryType::Semantic, "请求形状锁种子正文——足长正文").await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content":
                r#"{"stale": false, "misleading": false, "trivial": false, "reason": "正常"}"#}}]
        })))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    quality_pass(Arc::clone(&lt), &chat, 5, false)
        .await
        .unwrap();

    let reqs: Vec<Request> = server.received_requests().await.unwrap();
    assert!(!reqs.is_empty(), "至少一次 LLM 调用");
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"], QUALITY_SYSTEM_PROMPT,
        "system prompt 逐字（常量单源）"
    );
    let user: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(user["memory"]["type"], "semantic", "user JSON 带 type 层标");
    assert!(user["memory"]["body"].is_string(), "user JSON 带 body");
}

/// 与其他事件 kind 正交：质量轮不产 exposed 等无关事件。
#[tokio::test]
async fn quality_round_does_not_leak_other_event_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    add_active(&lt, MemoryType::Semantic, "正交性种子正文足长——再补几字").await;
    let (_srv, chat) = chat_returning(r#"{"stale": false}"#).await;
    quality_pass(Arc::clone(&lt), &chat, 5, false)
        .await
        .unwrap();
    assert!(
        lt.store
            .list_events_by_kind(EVENT_MEMORY_EXPOSED, 5)
            .await
            .unwrap()
            .is_empty(),
        "不产无关事件"
    );
}
