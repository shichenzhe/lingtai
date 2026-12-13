//! 模型接入设置热加载行为测试：`PUT /api/system/settings/llm` 保存后
//! 运行中的 LLM 槽位即时换新——不再要求重启。
//!
//! 全链串行：热刷新槽挂 `llm_settings` 进程级全局态，同进程并行用例
//! 互相覆盖会假红（后 attach 者持刷新权）——本文件用例全程持
//! `HOT_ATTACH_SERIAL` 锁串行完成。
//!
//! 消费面取证用 `GET /api/l0`（GenState.chat 槽——无 chat 且有
//! transcripts 时 503、有 chat 时打真端点）；换端点与清空步骤前先播种
//! 新行变缓存指纹（l0 缓存键于行内容指纹——指纹不变直接命中缓存不触
//! LLM，证不了槽已换）。

mod common;

use common::DataDir;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::llm_settings;
use lingtai_server::session_summary::GenState;
use lingtai_server::{AppState, ServeConfig, build_router_with_identities};
use lingtai_types::model::NewTranscript;
use serde_json::{Value, json};
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BOOTSTRAP: &str = "tok-hot-reload-bootstrap";

/// 热刷新面挂进程级全局态（后 attach 者持刷新权）：本文件用例全程
/// 持此锁串行，避免并行互相覆盖假红。tokio Mutex——守卫跨 await 持有。
static HOT_ATTACH_SERIAL: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// 起组装态：文件基线无 [llm.*]（GenState 无 chat——生产「未配置
/// chat」形态），governance 缺省关（写入面 extractor/judge 不注入）。
fn state_with(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:default",
        "default",
        None,
    ));
    AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

/// 假 chat 端点：`/chat/completions` 恒回 `content`。
async fn chat_server(content: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": content}}]
        })))
        .mount(&server)
        .await;
    server
}

/// 播种本人（"default" = bootstrap 超管固定身份）transcripts。
async fn upsert(lt: &Lingtai, machine: &str, session: &str, content: &str) {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: machine.into(),
                project: "lingtai".into(),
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

/// 带超管 token 的请求（GET/PUT/DELETE 通用）。
async fn call(
    app: &axum::Router,
    method_: &str,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method_).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(
            b.header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::from(body.unwrap_or_default().to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, v)
}

/// 热加载全链：保存 → 运行槽即时换新（l0 503→200）、换端点生效、
/// 设置面 running 反映热态（响应不带 restart_required）、清空回基线。
#[tokio::test]
async fn settings_llm_hot_reload_updates_running_slots() {
    let _serial = HOT_ATTACH_SERIAL.lock().await;
    llm_settings::init_with_ephemeral_key();
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let app = build_router_with_identities(
        st.clone(),
        Some(AuthIdentities::db_backed(
            Some(BOOTSTRAP.into()),
            lt.clone(),
        )),
    );
    // 热刷新面装配（生产在 run()；此处登记本 app 的槽与文件基线）
    llm_settings::attach_hot_for_test(&st);

    upsert(&lt, "mac-1", "s-1", "第一行：迁移方案敲定。").await;

    // 起点：无 chat 配置 + transcripts 在场 → l0 能力缺失 503
    let (status, body) = call(&app, "GET", "/api/l0", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    // 保存 chat = 端点 A → 即时生效：l0 200 且请求打到 A
    let a = chat_server("来自端点A的摘要。").await;
    let (status, body) = call(
        &app,
        "PUT",
        "/api/system/settings/llm",
        Some(
            &json!({"chat": {"base_url": a.uri(), "model": "gpt-x",
            "api_key": "sk-hot-1111111111"}})
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.get("restart_required").is_none(),
        "响应不再带 restart_required：{body}"
    );
    let (status, body) = call(&app, "GET", "/api/l0", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["summary"], "来自端点A的摘要。", "{body}");
    assert_eq!(
        a.received_requests().await.unwrap().len(),
        1,
        "首次计算恰一次 LLM 调用（打到端点 A）"
    );

    // 换端点 B：先变缓存指纹（新行），保存后摘要来自 B
    upsert(&lt, "mac-1", "s-2", "第二行：回滚脚本就绪。").await;
    let b = chat_server("来自端点B的摘要。").await;
    let (status, body) = call(
        &app,
        "PUT",
        "/api/system/settings/llm",
        Some(
            &json!({"chat": {"base_url": b.uri(), "model": "gpt-x",
            "api_key": "sk-hot-2222222222"}})
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(&app, "GET", "/api/l0", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["summary"], "来自端点B的摘要。",
        "槽已换到端点 B（A 不再被调用）：{body}"
    );
    assert_eq!(
        a.received_requests().await.unwrap().len(),
        1,
        "换端点后 A 不再有新请求"
    );

    // 设置面读数：running 反映端点 B（热态，非启动冻结值）、响应不带 restart_required
    let (status, body) = call(&app, "GET", "/api/system/settings/llm", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.get("restart_required").is_none(),
        "响应不再带 restart_required：{body}"
    );
    assert_eq!(
        body["running"]["chat"]["base_url"].as_str(),
        Some(b.uri().as_str()),
        "running 视图应反映热刷新后的生效值：{body}"
    );

    // 清空库内覆盖 → 回文件基线（无 chat）：变指纹后 l0 回 503
    upsert(&lt, "mac-1", "s-3", "第三行：监控接好。").await;
    let (status, body) = call(&app, "DELETE", "/api/system/settings/llm", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(&app, "GET", "/api/l0", None).await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "清空后回文件基线（无 chat）→ 能力缺失 503：{body}"
    );
}

/// 零配置启动（无 chat、无嵌入器）→ dream 循环存活、LLM 五级静默跳过；
/// 设置页保存 chat 后槽位原地重建，下一轮即开始编码——不需要重启。
#[tokio::test]
async fn settings_llm_hot_reload_revives_dream_started_without_chat() {
    use lingtai_server::dream_sched::{
        DreamChats, DreamChatsSlot, spawn_dream_scheduler_with_chat_slot,
    };

    let _serial = HOT_ATTACH_SERIAL.lock().await;
    llm_settings::init_with_ephemeral_key();
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let app = build_router_with_identities(
        st.clone(),
        Some(AuthIdentities::db_backed(
            Some(BOOTSTRAP.into()),
            lt.clone(),
        )),
    );

    // 一条待编码会话（水位未动 → 编码级有活干）
    upsert(&lt, "mac-1", "s-1", "迁移方案敲定：统一用 pnpm。").await;
    let t_id = lt
        .store
        .unprocessed_transcripts(None, 1, false)
        .await
        .unwrap()[0]
        .id
        .clone();

    // dream 槽：起点无 chat；与热刷新面共用同一条
    let dream: DreamChatsSlot = std::sync::Arc::new(std::sync::RwLock::new(DreamChats::build(
        &lingtai_server::LlmCfg::default(),
    )));
    llm_settings::attach_hot_for_test_with_dream(&st, dream.clone());

    let mut cfg = ServeConfig::default();
    cfg.dream.schedule_secs = 1;
    let task = spawn_dream_scheduler_with_chat_slot(st.clone(), &cfg, dream);

    // 起步阶段：无 chat，循环存活但不得写编码水位
    tokio::time::sleep(std::time::Duration::from_millis(1300)).await;
    assert!(
        !task.is_finished(),
        "无 chat 时 dream 循环应保持存活（热加载的消费者）"
    );
    assert!(
        lt.store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_none(),
        "无 chat 时 LLM 五级必须静默跳过"
    );

    // 设置页保存 chat → 下一轮开始编码（假 chat 回空数组：0 条记忆但水位推进）
    let a = chat_server("[]").await;
    let (status, body) = call(
        &app,
        "PUT",
        "/api/system/settings/llm",
        Some(
            &json!({"chat": {"base_url": a.uri(), "model": "gpt-x",
            "api_key": "sk-hot-3333333333"}})
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if lt
            .store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "保存 chat 后 10s 内应开始编码（tick=1s）"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(
        lt.store
            .get_dream_state("enc:o:default")
            .await
            .unwrap()
            .as_deref(),
        Some(t_id.as_str()),
        "水位应推进到唯一 transcript 的 id"
    );
    task.abort();
}
