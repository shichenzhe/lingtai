//! 写入面置信度判定集成测试（真实 Lingtai 门面往返）：客户端自报的
//! `confidence` 不采信——判定器（judge）在场取判定分，缺席取缺省 0.5；
//! 判定失败 fail-closed（留待审、不自动批）。判定器经 trait 注入，用例
//! 不依赖真模型（真模型行为证据见 docs/testing.md 的行为门说明）。
//!
//! 1. 无判定器：自报高置信不得越过高阈自动批、自报低置信不再强制留审，
//!    落库恒缺省 0.5；
//! 2. 判定分驱动置信度与自动批（过阈 active / 未过阈 pending / 无自动
//!    审策略时只落库不改状态）；
//! 3. 判定失败：缺省分 + 不自动批 + 落 `memories.added`、无 approved；
//! 4. 判定器收到类型 / 标题 / 正文；
//! 5. 抽取产物逐条判定（各条独立过阈）；
//! 6. 模型判定器：解析模型回显的分值，非数值输出报错。

use std::sync::Arc;

use lingtai_mcp::{
    AddExtractor, ConfidenceJudge, DirectBackend, ExtractCfg, JudgeInput, LlmConfidenceJudge,
    MemoryAddRequest, MemoryBackend,
};
use lingtai_memory::Lingtai;
use lingtai_types::model::MemoryStatus;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 恒定分判定器。
struct Fixed(f64);

#[async_trait::async_trait]
impl ConfidenceJudge for Fixed {
    async fn judge(&self, _input: &JudgeInput<'_>) -> anyhow::Result<f64> {
        Ok(self.0)
    }
}

/// 恒失败判定器（模拟模型不可达 / 输出不可解析）。
struct Failing;

#[async_trait::async_trait]
impl ConfidenceJudge for Failing {
    async fn judge(&self, _input: &JudgeInput<'_>) -> anyhow::Result<f64> {
        anyhow::bail!("judge unavailable")
    }
}

/// 记录入参的判定器：正文含「乙」给低分，其余给高分。
struct Recording(std::sync::Mutex<Vec<(String, Option<String>, String)>>);

#[async_trait::async_trait]
impl ConfidenceJudge for Recording {
    async fn judge(&self, input: &JudgeInput<'_>) -> anyhow::Result<f64> {
        self.0.lock().unwrap().push((
            input.type_.to_string(),
            input.title.map(str::to_string),
            input.body.to_string(),
        ));
        Ok(if input.body.contains('乙') { 0.2 } else { 0.9 })
    }
}

fn add_req(confidence: Option<f64>) -> MemoryAddRequest {
    MemoryAddRequest {
        type_: "semantic".into(),
        body: "部署窗口定在周三凌晨两点执行".into(),
        title: None,
        scope: Some("personal:hjx".into()),
        tags: vec![],
        sources: vec![],
        confidence,
        expires_at: None,
        trigger_at: None,
        occurred_at: None,
    }
}

fn backend(
    lt: Arc<Lingtai>,
    min: Option<f64>,
    judge: Option<Arc<dyn ConfidenceJudge>>,
) -> DirectBackend {
    DirectBackend::new(
        lt,
        "personal:hjx",
        "hjx",
        min.map(|min_confidence| lingtai_memory::AutoReviewPolicy {
            min_confidence,
            conflict_floor: None,
        }),
    )
    .with_judge(judge)
}

/// 各用例独占一个临时库目录；目录守卫存进静态表活到进程退出
/// （提前回收会删掉仍被引用的库文件）。
static KEEP: std::sync::Mutex<Vec<tempfile::TempDir>> = std::sync::Mutex::new(Vec::new());

async fn open() -> Arc<Lingtai> {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    KEEP.lock().unwrap().push(dir);
    lt
}

// ---- 1：无判定器——自报不采信 ----

#[tokio::test]
async fn client_confidence_is_ignored_without_judge() {
    let lt = open().await;
    // 显式高阈 + 自报 0.99：无判定器不得自动批，落库缺省 0.5
    let b = backend(Arc::clone(&lt), Some(0.9), None);
    let m = b.add(add_req(Some(0.99))).await.unwrap();
    assert_eq!(m.status, "pending", "自报高置信不再越过高阈自动批");
    assert_eq!(m.confidence, 0.5, "落库取缺省分而非自报分");

    // 缺省阈 + 自报 0.1：判定统一取缺省分，自报低值不再单独起作用
    let b = backend(lt, Some(0.5), None);
    let m = b.add(add_req(Some(0.1))).await.unwrap();
    assert_eq!(m.status, "active", "缺省分过缺省阈");
    assert_eq!(m.confidence, 0.5);
}

// ---- 2：判定分驱动置信度与自动批 ----

#[tokio::test]
async fn judge_score_drives_confidence_and_auto_approval() {
    // 判定高 + 自报低 + 高阈 → active，落判定分
    let lt = open().await;
    let b = backend(Arc::clone(&lt), Some(0.8), Some(Arc::new(Fixed(0.92))));
    let m = b.add(add_req(Some(0.1))).await.unwrap();
    assert_eq!(m.status, "active", "判定分过阈自动批");
    assert_eq!(m.confidence, 0.92, "落库取判定分");

    // 判定低 + 自报高 + 缺省阈 → pending，落判定分
    let b = backend(Arc::clone(&lt), Some(0.5), Some(Arc::new(Fixed(0.3))));
    let m = b.add(add_req(Some(0.99))).await.unwrap();
    assert_eq!(m.status, "pending", "判定分未过阈留待审");
    assert_eq!(m.confidence, 0.3, "自报高值被判定分覆盖");

    // 无自动审策略：判定分只落库（供人审参考），状态仍 pending
    let b = backend(lt, None, Some(Arc::new(Fixed(0.95))));
    let m = b.add(add_req(None)).await.unwrap();
    assert_eq!(m.status, "pending", "无策略恒 pending");
    assert_eq!(m.confidence, 0.95, "判定分照落库");
}

// ---- 3：判定失败 fail-closed ----

#[tokio::test]
async fn judge_failure_never_auto_approves() {
    let lt = open().await;
    let b = backend(Arc::clone(&lt), Some(0.5), Some(Arc::new(Failing)));
    let m = b.add(add_req(Some(0.99))).await.unwrap();
    assert_eq!(m.status, "pending", "判定失败不自动批（fail-closed）");
    assert_eq!(m.confidence, 0.5, "失败取缺省分");
    let added = lt
        .store
        .list_events_by_kind("memories.added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 1, "留审落 memories.added");
    let approved = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap();
    assert!(approved.is_empty(), "无 approved 审计");

    // 写入本身不被判定失败阻断（记忆照落库，只是留审）
    assert_eq!(m.status, "pending");
    assert!(lt.get(&m.id).await.unwrap().is_some());
}

// ---- 4：判定器入参 ----

#[tokio::test]
async fn judge_sees_type_title_and_body() {
    let lt = open().await;
    let rec = Arc::new(Recording(std::sync::Mutex::new(Vec::new())));
    let b = backend(
        lt,
        Some(0.5),
        Some(Arc::clone(&rec) as Arc<dyn ConfidenceJudge>),
    );
    let mut req = add_req(None);
    req.title = Some("部署窗口".into());
    b.add(req).await.unwrap();
    let seen = rec.0.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![(
            "semantic".to_string(),
            Some("部署窗口".to_string()),
            "部署窗口定在周三凌晨两点执行".to_string()
        )],
        "判定器收到类型 / 标题 / 正文"
    );
}

// ---- 5：抽取产物逐条判定 ----

/// 假 chat：对 `/chat/completions` 恒回 `content`（抽取器测试同款）。
async fn chat_returning(content: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": content}}]
        })))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn extracted_facts_are_judged_individually() {
    let server = chat_returning(
        r#"[{"body":"甲事实：发布前先跑全量测试再合并","type":"semantic","tags":[]},
            {"body":"乙事实：回滚预案保存在运维手册","type":"semantic","tags":[]}]"#,
    )
    .await;
    let chat_cfg = lingtai_llm::ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let ex = AddExtractor::new(
        lingtai_llm::ChatClient::new(&chat_cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let lt = open().await;
    let rec = Arc::new(Recording(std::sync::Mutex::new(Vec::new())));
    let b = backend(
        Arc::clone(&lt),
        Some(0.5),
        Some(Arc::clone(&rec) as Arc<dyn ConfidenceJudge>),
    )
    .with_extractor(Some(Arc::new(ex)));
    let mut req = add_req(Some(0.99));
    req.body =
        "这是一段足够长的正文，需要被拆分成多条原子事实，长度超过抽取门的十个字符阈值。".into();
    let m = b.add(req).await.unwrap();
    let ids = m.extracted_ids.clone().expect("抽取触发带 extracted_ids");
    assert_eq!(ids.len(), 2);
    assert_eq!(m.status, "active", "甲事实判定 0.9 过阈");
    assert_eq!(m.confidence, 0.9, "自报 0.99 被逐条判定分覆盖");
    let second = b.get(&ids[1]).await.unwrap().unwrap();
    assert_eq!(second.status, "pending", "乙事实判定 0.2 留待审");
    assert_eq!(second.confidence, 0.2);
    // 判定器恰被调用两次（逐条），不判原文
    assert_eq!(rec.0.lock().unwrap().len(), 2, "抽取产物逐条判定");
}

// ---- 6：模型判定器 ----

#[tokio::test]
async fn llm_judge_parses_score_and_fails_closed_on_garbage() {
    let server = chat_returning("{\"confidence\": 0.83}").await;
    let chat_cfg = lingtai_llm::ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let judge = LlmConfidenceJudge::new(lingtai_llm::ChatClient::new(&chat_cfg).unwrap());
    let score = judge
        .judge(&JudgeInput {
            type_: "semantic",
            title: None,
            body: "网关超时缺省是 30 秒",
        })
        .await
        .unwrap();
    assert!((score - 0.83).abs() < 1e-9, "解析模型回显分值：{score}");

    // 模型输出非数值 → Err（调用方 fail-closed）
    let bad = chat_returning("抱歉，我无法判断这条记忆。").await;
    let bad_cfg = lingtai_llm::ChatCfg {
        base_url: bad.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let judge = LlmConfidenceJudge::new(lingtai_llm::ChatClient::new(&bad_cfg).unwrap());
    let err = judge
        .judge(&JudgeInput {
            type_: "semantic",
            title: None,
            body: "网关超时缺省是 30 秒",
        })
        .await
        .expect_err("非数值输出应报错");
    assert!(
        err.to_string().contains("confidence"),
        "错误指向分值解析：{err}"
    );

    // 状态不动：pending 记忆不受判定器影响（判定只发生在写入面）
    let lt = open().await;
    let b = backend(Arc::clone(&lt), None, None);
    let m = b.add(add_req(None)).await.unwrap();
    assert_eq!(m.status, MemoryStatus::Pending.as_str());
}

/// 判定调用的输出上限要给思维链留余量：推理 token 计入 `max_tokens`，
/// 上限太小时正文被截断、判定按失败处理。锁请求体上的下限。
#[tokio::test]
async fn llm_judge_request_leaves_room_for_reasoning_tokens() {
    let server = chat_returning("{\"confidence\": 0.9}").await;
    let chat_cfg = lingtai_llm::ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let judge = LlmConfidenceJudge::new(lingtai_llm::ChatClient::new(&chat_cfg).unwrap());
    judge
        .judge(&JudgeInput {
            type_: "semantic",
            title: None,
            body: "网关超时缺省是 30 秒",
        })
        .await
        .unwrap();
    let received = server.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&received[0].body).unwrap();
    let max_tokens = body["max_tokens"].as_u64().expect("请求体带 max_tokens");
    assert!(
        max_tokens >= 2048,
        "判定输出上限须容纳思维链的推理 token，实际 {max_tokens}"
    );
}
