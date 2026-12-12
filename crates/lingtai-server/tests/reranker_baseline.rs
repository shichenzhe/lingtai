//! 配置文件基线上首次覆盖槽位：表单密钥留空 = 「保持不变」（页面提示
//! 原话），重排槽的形态键不在 = 沿用基线形态；显式清空才丢密钥。
//! 独立测试文件：文件基线是进程级全局态，不与同进程用例并行。

mod common;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::DataDir;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::ServeConfig;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::llm_settings;
use lingtai_server::session_summary::GenState;
use lingtai_server::{AppState, build_router_with_identities};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-reranker-baseline-bootstrap";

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

#[tokio::test]
async fn first_override_inherits_key_and_form_from_file_baseline() {
    llm_settings::init_with_ephemeral_key();
    // 文件基线：Cohere 形态的本地重排端点带密钥；对话槽同样带密钥
    let cfg: ServeConfig = toml::from_str(
        "[llm.reranker]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         api_key = \"sk-file-rerank-0001\"\nformat = \"cohere\"\nmodel = \"bge-reranker-v2-m3\"\n\
         [llm.chat]\nbase_url = \"http://127.0.0.1:8/v1\"\napi_key = \"sk-file-chat-0002\"\nmodel = \"gpt-file\"\n",
    )
    .unwrap();
    llm_settings::set_file_base_for_test(cfg.llm.clone());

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

    // 起点：运行态来自配置文件——页面据此提示「已保存（尾号…）；留空则保持不变」
    let (_, v) = call(&app, "GET", "/api/system/settings/llm", None).await;
    assert_eq!(v["running"]["reranker"]["api_key_set"], true, "{v}");
    assert_eq!(v["saved"]["reranker"], Value::Null, "尚无库内覆盖：{v}");

    // 设置页只改地址（密钥留空、表单无形态字段）
    let (status, v) = call(
        &app,
        "PUT",
        "/api/system/settings/llm",
        Some(
            json!({ "reranker": { "base_url": "http://127.0.0.1:10/v1", "model": "bge-reranker-v2-m3" } })
                .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");

    let (_, v) = call(&app, "GET", "/api/system/settings/llm", None).await;
    assert_eq!(
        v["running"]["reranker"]["base_url"], "http://127.0.0.1:10/v1",
        "{v}"
    );
    assert_eq!(
        v["running"]["reranker"]["api_key_set"], true,
        "「留空则保持不变」：文件基线的密钥应随首次覆盖沿用：{v}"
    );
    assert_eq!(
        v["running"]["reranker"]["format"], "cohere",
        "表单没带形态键：沿用文件基线的形态：{v}"
    );

    // 各槽同法：对话槽首次覆盖、密钥留空 → 文件基线的密钥沿用；显式清空才丢
    let (status, v) = call(
        &app,
        "PUT",
        "/api/system/settings/llm",
        Some(
            json!({ "chat": { "base_url": "http://127.0.0.1:11/v1", "model": "gpt-x" } })
                .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (_, v) = call(&app, "GET", "/api/system/settings/llm", None).await;
    assert_eq!(
        v["running"]["chat"]["api_key_hint"], "…0002",
        "沿用文件基线的对话槽密钥：{v}"
    );

    let (status, v) = call(
        &app,
        "PUT",
        "/api/system/settings/llm",
        Some(json!({ "chat": { "base_url": "http://127.0.0.1:11/v1", "model": "gpt-x", "api_key": "" } }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (_, v) = call(&app, "GET", "/api/system/settings/llm", None).await;
    assert_eq!(
        v["running"]["chat"]["api_key_set"], false,
        "显式清空：不带密钥：{v}"
    );
}
