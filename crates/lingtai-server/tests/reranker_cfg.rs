//! 重排槽配置面的行为测试：
//!
//! 1. 保存：设置页表单只带地址 / 模型名 / 密钥（不带 `format` 键）——已存的
//!    Cohere 形态不得被静默重置成 TEI；显式给出才改；模型名键不在沿用、
//!    `null` 清空；留空的密钥沿用；拼错的字段名整次拒绝；
//! 2. 「测试连接」：表单不带形态时沿用已存形态去探测（Cohere 形态端点收
//!    `documents`，收到 TEI 形状的 `texts` 回 422）；
//! 3. 系统观测面的模型能力位 / 密钥位读运行态：保存重排槽即为 true，清空
//!    回基线后回落。
//!
//! 配置文件基线上的沿用另见 `reranker_baseline.rs`（文件基线是进程级
//! 全局态，独立进程跑）。

mod common;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::llm_settings;
use lingtai_server::session_summary::GenState;
use lingtai_server::{AppState, build_router_with_identities};
use serde_json::{Value, json};
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BOOTSTRAP: &str = "tok-reranker-cfg-bootstrap";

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

async fn put(app: &axum::Router, body: Value) -> Value {
    let (status, v) = call(
        app,
        "PUT",
        "/api/system/settings/llm",
        Some(json!({ "reranker": body }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v
}

/// Cohere 形态的假重排端点：收 `documents`（另带 model 透传）回 `results`；
/// 收 TEI 形态的 `texts` 回 422（真端点对形状不符就是这样拒的）。
async fn cohere_rerank_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .and(body_partial_json(json!({
            "query": "lingtai 连通性探测", "documents": ["记忆条目甲", "记忆条目乙"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "index": 0, "relevance_score": 0.9 },
                { "index": 1, "relevance_score": 0.1 },
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/rerank"))
        .respond_with(ResponseTemplate::new(422).set_body_string(
            "{\"detail\":[{\"loc\":[\"body\",\"documents\"],\"msg\":\"field required\"}]}",
        ))
        .expect(0)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn reranker_keeps_cohere_form_when_resaved_without_the_form_field() {
    llm_settings::init_with_ephemeral_key();
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 首次保存显式给了形态
    let v = put(
        &app,
        json!({ "base_url": "http://127.0.0.1:9/v1", "model": "bge-reranker-v2-m3",
                "api_key": "sk-rerank-00000001", "format": "cohere" }),
    )
    .await;
    assert_eq!(v["saved"]["reranker"]["format"], "cohere", "{v}");

    // 设置页表单再次保存：只带地址 / 模型名，密钥留空——形态应保持
    let v = put(
        &app,
        json!({ "base_url": "http://127.0.0.1:10/v1", "model": "bge-reranker-v2-m3" }),
    )
    .await;
    assert_eq!(
        v["saved"]["reranker"]["base_url"], "http://127.0.0.1:10/v1",
        "{v}"
    );
    assert_eq!(
        v["saved"]["reranker"]["api_key_set"], true,
        "留空沿用已存密钥：{v}"
    );
    assert_eq!(
        v["saved"]["reranker"]["format"], "cohere",
        "表单没带形态键时不得重置为 TEI：{v}"
    );

    // 显式给出形态则以其为准；模型名三态：键不在 = 沿用，null = 清空
    let v = put(
        &app,
        json!({ "base_url": "http://127.0.0.1:10/v1", "format": "tei" }),
    )
    .await;
    assert_eq!(v["saved"]["reranker"]["format"], "tei", "显式形态优先：{v}");
    assert_eq!(
        v["saved"]["reranker"]["model"], "bge-reranker-v2-m3",
        "模型名键不在：沿用已存值：{v}"
    );
    let v = put(
        &app,
        json!({ "base_url": "http://127.0.0.1:10/v1", "model": null, "format": "cohere" }),
    )
    .await;
    assert_eq!(
        v["saved"]["reranker"]["model"],
        Value::Null,
        "显式 null：清空模型名：{v}"
    );

    // 未知字段照旧整次拒绝（不静默吞掉）
    let (status, v) = call(
        &app,
        "PUT",
        "/api/system/settings/llm",
        Some(
            json!({ "reranker": { "base_url": "http://127.0.0.1:10/v1", "frmot": "cohere" } })
                .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "拼错的字段名应报错：{v}");
}

#[tokio::test]
async fn reranker_probe_uses_saved_form_when_form_omits_it() {
    llm_settings::init_with_ephemeral_key();
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let server = cohere_rerank_server().await;

    put(
        &app,
        json!({ "base_url": server.uri(), "model": "bge-reranker-v2-m3",
                "api_key": "sk-rerank-00000002", "format": "cohere" }),
    )
    .await;

    // 「测试连接」用表单当前值（设置页表单没有形态字段）
    let (_, v) = call(
        &app,
        "POST",
        "/api/system/settings/llm/test",
        Some(
            json!({ "slot": "reranker",
                      "config": { "base_url": server.uri(), "model": "bge-reranker-v2-m3" } })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(v["ok"], true, "应沿用已存形态探测：{v}");
}

/// 起可热刷新的组装态（与 hot_reload.rs 同款：文件基线无 [llm.*]）。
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

#[tokio::test]
async fn system_capability_flags_follow_hot_reload() {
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

    let (_, before) = call(&app, "GET", "/api/system/config", None).await;
    assert_eq!(before["capability"]["llm_reranker"], false, "{before}");

    put(
        &app,
        json!({ "base_url": "http://127.0.0.1:9/v1", "model": "r" }),
    )
    .await;

    let (_, after) = call(&app, "GET", "/api/system/config", None).await;
    assert_eq!(
        after["capability"]["llm_reranker"], true,
        "保存即生效后，系统观测页的能力位应反映运行态：{after}"
    );
    assert_eq!(
        after["auth"]["secrets"]["llm_reranker_api_key"], false,
        "{after}"
    );

    // 换成带密钥的配置：密钥位同样随运行态
    put(
        &app,
        json!({ "base_url": "http://127.0.0.1:9/v1", "model": "r", "api_key": "sk-live-cap-0001" }),
    )
    .await;
    let (_, after) = call(&app, "GET", "/api/system/config", None).await;
    assert_eq!(
        after["auth"]["secrets"]["llm_reranker_api_key"], true,
        "{after}"
    );

    // 清空覆盖回基线（无重排）：能力位回落
    let (status, _) = call(&app, "DELETE", "/api/system/settings/llm", None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, after) = call(&app, "GET", "/api/system/config", None).await;
    assert_eq!(
        after["capability"]["llm_reranker"], false,
        "清空后能力位应回落到基线：{after}"
    );
    assert_eq!(
        after["auth"]["secrets"]["llm_reranker_api_key"], false,
        "{after}"
    );
}
