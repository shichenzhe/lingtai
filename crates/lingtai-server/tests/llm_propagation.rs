//! 模型接入设置的跨进程传播行为测试：库内文档被**另一进程**改写后，
//! 本进程的运行槽位在一个周期内拉平（进程内槽位即缓存，到期从库里
//! 重取）。
//!
//! 单测试函数：热刷新槽挂 `llm_settings` 进程级全局态，同进程并行用例
//! 互相覆盖会假红。多进程形态在单进程内模拟——本进程经保存接口先后
//! 落两份文档，再把先前的密文原样回写库内（与「另一进程保存了另一
//! 份」在库内同构）；此时本进程槽位无人触碰，正是另一副本的滞后态。
//!
//! 消费面取证用 `GET /api/l0`（无 chat 且有 transcripts 时 503、有
//! chat 时打真端点）；每次 l0 前先播种新行变缓存指纹（指纹不变直接
//! 命中缓存不触 LLM）。

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::llm_settings;
use lingtai_server::session_summary::GenState;
use lingtai_server::{AppState, build_router_with_identities};
use lingtai_types::model::NewTranscript;
use serde_json::{Value, json};
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::DataDir;

const BOOTSTRAP: &str = "tok-llm-propagation-bootstrap";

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

async fn upsert(lt: &Lingtai, session: &str, content: &str) {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "mac-1".into(),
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

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<String>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(
            b.header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::from(body.unwrap_or_default()))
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

async fn save_chat(app: &axum::Router, endpoint: &MockServer) {
    let (status, body) = call(
        app,
        "PUT",
        "/api/system/settings/llm",
        Some(
            json!({"chat": {"base_url": endpoint.uri(), "model": "gpt-x",
                "api_key": "sk-prop-0000000001"}})
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// 滞后副本在一个传播周期内拉平；拉平后旧端点不再被调用，设置面
/// 读数随之反映。
#[tokio::test]
async fn stale_process_pulls_settings_changed_behind_its_back() {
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
    llm_settings::attach_hot_for_test(&st);

    // 本进程经保存接口先后落到端点 A、端点 B（此刻运行 B）
    let a = chat_server("来自端点A").await;
    let b = chat_server("来自端点B").await;
    save_chat(&app, &a).await;
    let sealed_a = lt
        .store
        .get_dream_state(llm_settings::KV_KEY)
        .await
        .unwrap()
        .expect("保存后库内有密文");
    save_chat(&app, &b).await;

    // 「另一进程」把库内文档改回端点 A 那份；本进程槽位无人触碰
    lt.store
        .set_dream_state(llm_settings::KV_KEY, &sealed_a)
        .await
        .unwrap();
    upsert(&lt, "s-0", "第零行：变缓存指纹。").await;
    let (_, body) = call(&app, "GET", "/api/l0", None).await;
    assert_eq!(body["summary"], "来自端点B", "重取之前仍是旧配置");

    // 传播循环（生产 30 秒一轮，此处 1 秒）启动后拉平到端点 A
    let loop_handle = llm_settings::spawn_propagation_every(1).expect("已装配热刷新面");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut n = 0usize;
    let mut flipped = false;
    while Instant::now() < deadline {
        n += 1;
        upsert(&lt, &format!("s-{n}"), &format!("第{n}行：变缓存指纹。")).await;
        let (status, body) = call(&app, "GET", "/api/l0", None).await;
        if status == StatusCode::OK && body["summary"] == "来自端点A" {
            flipped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(
        flipped,
        "传播循环应在一个周期内把运行槽位换到端点 A（轮询 {n} 次）"
    );
    let b_count_after_flip = b.received_requests().await.unwrap().len();
    let a_count_after_flip = a.received_requests().await.unwrap().len();

    // 拉平后再走一次 l0：仍打端点 A，端点 B 不再有新请求
    n += 1;
    upsert(&lt, &format!("s-{n}"), &format!("第{n}行：变缓存指纹。")).await;
    let (status, body) = call(&app, "GET", "/api/l0", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["summary"], "来自端点A", "{body}");
    assert_eq!(
        b.received_requests().await.unwrap().len(),
        b_count_after_flip,
        "拉平后端点 B 不再被调用"
    );
    assert_eq!(
        a.received_requests().await.unwrap().len(),
        a_count_after_flip + 1,
        "拉平后的 l0 恰打一次端点 A"
    );
    loop_handle.abort();

    // 设置面读数反映拉平后的生效值
    let (_, body) = call(&app, "GET", "/api/system/settings/llm", None).await;
    assert_eq!(
        body["running"]["chat"]["base_url"].as_str(),
        Some(a.uri().as_str()),
        "{body}"
    );
}

/// 生产挂点：传播循环在 run() 装配热刷新面后无条件启动（api 副本不跑
/// 调度器但持有检索/生成/写入面槽位——落进角色门即红），间隔 30 秒。
#[test]
fn propagation_loop_is_spawned_for_every_role_at_30s() {
    let run = include_str!("../src/run.rs");
    let spawn = run
        .find("llm_settings::spawn_propagation()")
        .expect("run() 应启动模型接入设置的传播循环");
    let gate = run
        .find("cfg.server.role.runs_schedulers()")
        .expect("serve_loop 应有调度器角色门");
    assert!(
        spawn < gate,
        "传播循环的启动应在调度器角色门之前（所有角色都拉平）"
    );
    let settings = include_str!("../src/llm_settings.rs");
    assert!(
        settings.contains("PROPAGATE_INTERVAL_SECS: u64 = 30"),
        "传播间隔应为 30 秒"
    );
}
