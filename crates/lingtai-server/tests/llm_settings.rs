//! 模型接入设置（系统设置面）集成测试：`/api/system/settings/llm` 四端点
//! （GET / PUT / DELETE / POST …/test）——库内覆盖文档的往返、密钥加密
//! 落库与脱敏回显、校验、删除、连通性探测不落库、审计不带密钥、非超管
//! 403。
//!
//! 1. 往返：保存后读回脱敏（`api_key` 不回显、只回已设置布尔 + 尾 4
//!    位）；kv 原文是密文（不含明文密钥 / 模型名）；未带密钥的再次保存
//!    沿用已存密钥；响应不再带 `restart_required`（热加载 + 跨进程传播
//!    后无待重启语义）；审计 `settings.updated` 的 payload 不含密钥；
//! 2. 校验：地址 / 模型名 / 向量维度非法 400（带 `code` 与 `field`），
//!    且不落库；
//! 3. 删除：整份清空回基线，审计 payload 点名被清槽位；
//! 4. 探测：chat / embedding / reranker 对**未保存**的配置发真实请求，
//!    结果内联回传（成功 / 失败 / 维度不符），不落库；
//! 5. `timeout_secs` 三态：键不在 = 沿用、`null` = 清除、数字 = 覆盖、
//!    `0` → 400 字段 `<槽>.timeout_secs` 且视图不变；探测请求体带这个键
//!    不被拒，探测预算仍是 15 秒。

mod common;

use common::{DataDir, authed_test_app, create_user};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_store::backend::StoreBackend;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BOOTSTRAP: &str = "tok-llm-settings-bootstrap";

/// 进程级密钥初始化（首个到达的用例落定，同进程后续用例复用）。
async fn app() -> (axum::Router, std::sync::Arc<lingtai_memory::Lingtai>) {
    lingtai_server::llm_settings::init_with_ephemeral_key();
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    (app, lt)
}

async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if !token.is_empty() {
        b = b.header("authorization", format!("Bearer {token}"));
    }
    if !body.is_empty() {
        b = b.header("content-type", "application/json");
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn json(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

const CHAT: &str =
    r#"{"base_url":"http://127.0.0.1:9/v1","model":"gpt-x","api_key":"sk-secret-1234567890"}"#;

async fn get(app: &axum::Router) -> (StatusCode, serde_json::Value) {
    let resp = bearer(app, BOOTSTRAP, "GET", "/api/system/settings/llm", "").await;
    let status = resp.status();
    (status, json(resp).await)
}

async fn put(app: &axum::Router, body: &str) -> (StatusCode, serde_json::Value) {
    let resp = bearer(app, BOOTSTRAP, "PUT", "/api/system/settings/llm", body).await;
    let status = resp.status();
    (status, json(resp).await)
}

async fn settings_events(lt: &lingtai_memory::Lingtai) -> Vec<lingtai_store::backend::Event> {
    StoreBackend::list_events_by_kind(&*lt.store, "settings.updated", 20)
        .await
        .unwrap()
}

// ---- 1：往返 / 加密落库 / 脱敏 / 沿用密钥 / 重启标志 / 审计 ----

#[tokio::test]
async fn llm_settings_roundtrip_is_encrypted_masked_and_audited() {
    let (app, lt) = app().await;

    // 初始：无库内覆盖，与启动套用一致（无待生效）
    let (status, v) = get(&app).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["saved"]["chat"], serde_json::Value::Null);
    assert!(
        v.get("restart_required").is_none(),
        "响应不再带 restart_required：{v}"
    );
    assert_eq!(v["secrets_ready"], true, "密钥可用");
    assert_eq!(v["vector_dims"], 1024, "缺省向量维度");

    // 保存 chat 槽
    let (status, v) = put(&app, &format!(r#"{{"chat":{CHAT}}}"#)).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(
        v.get("restart_required").is_none(),
        "响应不再带 restart_required：{v}"
    );
    assert_eq!(v["slots"], serde_json::json!(["chat"]));
    let chat = &v["saved"]["chat"];
    assert_eq!(chat["model"], "gpt-x");
    assert_eq!(chat["api_key_set"], true);
    assert!(chat.get("api_key").is_none(), "密钥不回显：{chat}");
    assert_eq!(chat["api_key_hint"], "…7890", "只回尾 4 位");

    // kv 原文是密文：不含明文密钥与模型名
    let raw = StoreBackend::get_dream_state(&*lt.store, "settings:llm")
        .await
        .unwrap()
        .expect("库内应有设置文档");
    assert!(!raw.contains("sk-secret"), "密钥明文不得落库：{raw}");
    assert!(!raw.contains("gpt-x"), "文档整体加密落库：{raw}");

    // GET 读回同一脱敏视图 + 待生效标志
    let (status, v) = get(&app).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["saved"]["chat"]["model"], "gpt-x");
    assert_eq!(v["saved"]["chat"]["api_key_hint"], "…7890");
    assert!(
        v.get("restart_required").is_none(),
        "响应不再带 restart_required：{v}"
    );

    // 再次保存不带密钥 → 沿用已存密钥
    let (status, v) = put(
        &app,
        r#"{"chat":{"base_url":"http://127.0.0.1:9/v1","model":"gpt-y"}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["saved"]["chat"]["model"], "gpt-y");
    assert_eq!(
        v["saved"]["chat"]["api_key_set"], true,
        "未带密钥沿用已存密钥"
    );
    assert_eq!(v["saved"]["chat"]["api_key_hint"], "…7890");

    // 显式空串 → 清空密钥
    let (status, v) = put(
        &app,
        r#"{"chat":{"base_url":"http://127.0.0.1:9/v1","model":"gpt-y","api_key":""}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["saved"]["chat"]["api_key_set"], false, "显式空串清空密钥");

    // 清空 chat 槽 → 回到与启动套用一致的空文档，无待生效
    let (status, v) = put(&app, r#"{"chat":null}"#).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["saved"]["chat"], serde_json::Value::Null);
    assert!(
        v.get("restart_required").is_none(),
        "响应不再带 restart_required：{v}"
    );

    // 审计：四次有效写（保存 / 改模型 / 清密钥 / 清槽位）各一条，payload
    // 不含密钥
    let events = settings_events(&lt).await;
    assert_eq!(events.len(), 4, "{events:?}");
    assert!(events.iter().all(|e| e.actor == "human:default"));
    assert!(
        events
            .iter()
            .all(|e| !e.payload.to_string().contains("sk-secret")),
        "审计 payload 不含密钥：{events:?}"
    );
    let cleared = events
        .iter()
        .find(|e| e.payload["cleared"].is_array())
        .expect("清空事件");
    assert_eq!(cleared.payload["cleared"], serde_json::json!(["chat"]));
}

// ---- 2：校验 400 不落库 / 非超管 403 ----

#[tokio::test]
async fn llm_settings_put_validates_and_gates() {
    let (app, lt) = app().await;

    for (label, body, field) in [
        (
            "地址非法",
            r#"{"chat":{"base_url":"not-a-url","model":"m"}}"#,
            "chat.base_url",
        ),
        (
            "模型名为空",
            r#"{"chat":{"base_url":"http://127.0.0.1:9/v1","model":"  "}}"#,
            "chat.model",
        ),
        (
            "向量维度不符",
            r#"{"embedding":{"base_url":"http://127.0.0.1:9/v1","model":"bge","dims":768}}"#,
            "embedding.dims",
        ),
        (
            "精排地址非法",
            r#"{"reranker":{"base_url":"ftp://x"}}"#,
            "reranker.base_url",
        ),
        (
            "字段类型非法",
            r#"{"chat":{"base_url":42,"model":"m"}}"#,
            "body",
        ),
    ] {
        let (status, v) = put(&app, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}：{v}");
        assert_eq!(v["code"], "invalid", "{label}");
        assert_eq!(v["field"], field, "{label}");
    }
    assert!(
        StoreBackend::get_dream_state(&*lt.store, "settings:llm")
            .await
            .unwrap()
            .is_none(),
        "400 不落库"
    );
    assert!(settings_events(&lt).await.is_empty(), "400 不落审计");

    // 非超管：四路由全 403（face=system）
    let tok = create_user(&app, BOOTSTRAP, "oliver").await;
    for (method, uri, body) in [
        ("GET", "/api/system/settings/llm", ""),
        ("PUT", "/api/system/settings/llm", r#"{"chat":null}"#),
        ("DELETE", "/api/system/settings/llm", ""),
        (
            "POST",
            "/api/system/settings/llm/test",
            r#"{"slot":"chat","config":{}}"#,
        ),
    ] {
        let resp = bearer(&app, &tok, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(
            json(resp).await["error"],
            "forbidden for scope system as admin",
            "{method} {uri}"
        );
    }
}

// ---- 3：删除 ----

#[tokio::test]
async fn llm_settings_delete_clears_everything() {
    let (app, lt) = app().await;
    let (status, _) = put(
        &app,
        &format!(r#"{{"chat":{CHAT},"reranker":{{"base_url":"http://127.0.0.1:9"}}}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/system/settings/llm", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json(resp).await;
    assert!(
        v.get("restart_required").is_none(),
        "响应不再带 restart_required：{v}"
    );
    let (status, v) = get(&app).await;
    assert_eq!(status, StatusCode::OK);
    for slot in ["chat", "chat_small", "embedding", "reranker", "vision"] {
        assert_eq!(v["saved"][slot], serde_json::Value::Null, "{slot} 已清");
    }
    assert!(
        StoreBackend::get_dream_state(&*lt.store, "settings:llm")
            .await
            .unwrap()
            .is_none(),
        "kv 行已删"
    );
    let events = settings_events(&lt).await;
    let cleared = events
        .iter()
        .find(|e| e.payload["cleared"].is_array())
        .expect("删除事件");
    let mut names: Vec<&str> = cleared.payload["cleared"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["chat", "reranker"], "点名被清槽位");

    // 再删：幂等 200
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/system/settings/llm", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
}

// ---- 4：连通性探测（不落库） ----

async fn mock(uri_path: &str, status: u16, body: serde_json::Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(uri_path))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(&server)
        .await;
    server
}

fn base(server: &MockServer) -> String {
    format!("{}/v1", server.uri())
}

async fn test_call(app: &axum::Router, body: &str) -> (StatusCode, serde_json::Value) {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/system/settings/llm/test",
        body,
    )
    .await;
    let status = resp.status();
    (status, json(resp).await)
}

#[tokio::test]
async fn llm_settings_test_endpoint_probes_without_saving() {
    let (app, lt) = app().await;

    // chat：成功——回 ok + 耗时，请求带模型名与密钥
    let chat_srv = mock(
        "/v1/chat/completions",
        200,
        serde_json::json!({"choices": [{"message": {"role": "assistant", "content": "ok"}}]}),
    )
    .await;
    let (status, v) = test_call(
        &app,
        &format!(
            r#"{{"slot":"chat","config":{{"base_url":"{}","model":"probe-model","api_key":"sk-probe-1234567890"}}}}"#,
            base(&chat_srv)
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["latency_ms"].as_u64().is_some(), "回耗时：{v}");
    let received = chat_srv.received_requests().await.unwrap();
    let sent: serde_json::Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(sent["model"], "probe-model");
    assert!(
        received[0]
            .headers
            .get("authorization")
            .is_some_and(|v| v == "Bearer sk-probe-1234567890"),
        "探测请求携带密钥"
    );

    // chat：端点 500 → ok:false 带原因（HTTP 仍 200，结果内联）
    let bad_srv = mock(
        "/v1/chat/completions",
        500,
        serde_json::json!({"error": "boom"}),
    )
    .await;
    let (status, v) = test_call(
        &app,
        &format!(
            r#"{{"slot":"chat","config":{{"base_url":"{}","model":"m"}}}}"#,
            base(&bad_srv)
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], false, "{v}");
    assert!(
        v["detail"].as_str().is_some_and(|d| d.contains("500")),
        "原因带状态码：{v}"
    );

    // embedding：维度与库内一致 → ok；不一致 → ok:false 点名两边维度
    let dims_ok = serde_json::json!({"data": [{"embedding": vec![0.0f64; 1024], "index": 0}]});
    let emb_srv = mock("/v1/embeddings", 200, dims_ok).await;
    let (status, v) = test_call(
        &app,
        &format!(
            r#"{{"slot":"embedding","config":{{"base_url":"{}","model":"bge-m3"}}}}"#,
            base(&emb_srv)
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["dims"], 1024, "回报模型实际维度");

    let emb_bad = mock(
        "/v1/embeddings",
        200,
        serde_json::json!({"data": [{"embedding": [0.1, 0.2, 0.3], "index": 0}]}),
    )
    .await;
    let (status, v) = test_call(
        &app,
        &format!(
            r#"{{"slot":"embedding","config":{{"base_url":"{}","model":"small"}}}}"#,
            base(&emb_bad)
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], false, "维度不符 = 不可用于本库");
    assert_eq!(v["dims"], 3);
    assert!(
        v["detail"].as_str().unwrap().contains("1024"),
        "点名库内维度：{v}"
    );

    // reranker（TEI 形态）→ ok
    let rr_srv = mock(
        "/rerank",
        200,
        serde_json::json!([{"index": 0, "score": 0.9}, {"index": 1, "score": 0.1}]),
    )
    .await;
    let (status, v) = test_call(
        &app,
        &format!(
            r#"{{"slot":"reranker","config":{{"base_url":"{}"}}}}"#,
            rr_srv.uri()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");

    // 入参校验：未知槽位 / 地址非法 → 400
    for (label, body) in [
        ("未知槽位", r#"{"slot":"nope","config":{}}"#),
        (
            "地址非法",
            r#"{"slot":"chat","config":{"base_url":"x","model":"m"}}"#,
        ),
        ("字段类型非法", r#"{"slot":"chat","config":{"base_url":1}}"#),
        ("请求体非 JSON", "not json"),
    ] {
        let (status, v) = test_call(&app, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}：{v}");
        assert_eq!(v["code"], "invalid", "{label}");
    }

    // 探测全程不落库、不落审计
    assert!(
        StoreBackend::get_dream_state(&*lt.store, "settings:llm")
            .await
            .unwrap()
            .is_none(),
        "探测不落库"
    );
    assert!(settings_events(&lt).await.is_empty(), "探测不落审计");
}

// ---- 5：timeout_secs 三态（沿用 / 清除 / 覆盖 / 0 拒）与探测预算 ----

/// `timeout_secs` 在设置面的三态与 0 拒：三个形态（chat / embedding /
/// reranker）各走一遍——带键保存 → GET 视图里是那个数；再存一次不带键
/// → 还是那个数（沿用源与 `api_key` 同一条链）；`null` → 视图里不再有
/// 这个键；`0` → 400、`field` 点名 `<槽>.timeout_secs`、视图不变。末尾
/// 两步：探测请求体带 `timeout_secs`——chat 一支给 1、端点延时 2 秒 →
/// 探测成功（预算 15 秒是覆盖，配置键不收紧它）；重排一支给 120 → 不是
/// 400、探测成功。
#[tokio::test]
async fn llm_settings_timeout_secs_inherits_clears_and_rejects_zero() {
    let (app, _lt) = app().await;

    for (slot, fields, num) in [
        (
            "chat",
            r#""base_url":"http://127.0.0.1:9/v1","model":"gpt-x""#,
            300u64,
        ),
        (
            "embedding",
            r#""base_url":"http://127.0.0.1:9/v1","model":"bge-m3""#,
            120,
        ),
        ("reranker", r#""base_url":"http://127.0.0.1:9""#, 45),
    ] {
        let put_slot = |extra: &str| format!(r#"{{"{slot}":{{{fields}{extra}}}}}"#);

        // 带键保存 → 响应与 GET 视图里是那个数
        let (status, v) = put(&app, &put_slot(&format!(",\"timeout_secs\":{num}"))).await;
        assert_eq!(status, StatusCode::OK, "{slot}：{v}");
        assert_eq!(v["saved"][slot]["timeout_secs"], num, "{slot}：{v}");
        let (_, g) = get(&app).await;
        assert_eq!(g["saved"][slot]["timeout_secs"], num, "{slot}：{g}");

        // 再存一次不带键 → 还是那个数（沿用已存值）
        let (status, v) = put(&app, &put_slot("")).await;
        assert_eq!(status, StatusCode::OK, "{slot}：{v}");
        assert_eq!(
            v["saved"][slot]["timeout_secs"], num,
            "{slot} 不带键沿用已存超时"
        );

        // null → 视图里不再有这个键（清除回缺省）
        let (status, v) = put(&app, &put_slot(",\"timeout_secs\":null")).await;
        assert_eq!(status, StatusCode::OK, "{slot}：{v}");
        assert!(
            v["saved"][slot].get("timeout_secs").is_none(),
            "{slot} 清除后视图不再有该键：{v}"
        );

        // 0 → 400、field 点名该键、视图不变
        let (_, before) = get(&app).await;
        let (status, v) = put(&app, &put_slot(",\"timeout_secs\":0")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{slot}：{v}");
        assert_eq!(
            v["field"],
            format!("{slot}.timeout_secs"),
            "{slot} 0 应点名超时键：{v}"
        );
        let (_, after) = get(&app).await;
        assert_eq!(before["saved"], after["saved"], "{slot} 400 不落库");
    }

    // 探测：chat 给 1、端点延时 2 秒 → 探测成功（探测预算 15 秒是覆盖，
    // 配置键不收紧它）
    let chat_srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": "ok"}}]
                }))
                .set_delay(std::time::Duration::from_secs(2)),
        )
        .mount(&chat_srv)
        .await;
    let (status, v) = test_call(
        &app,
        &format!(
            r#"{{"slot":"chat","config":{{"base_url":"{}","model":"m","timeout_secs":1}}}}"#,
            base(&chat_srv)
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "探测预算 15 秒不被配置键收紧：{v}");

    // 探测：重排一支给 120 → 不是 400、探测成功
    let rr_srv = mock(
        "/rerank",
        200,
        serde_json::json!([{"index": 0, "score": 0.9}, {"index": 1, "score": 0.1}]),
    )
    .await;
    let (status, v) = test_call(
        &app,
        &format!(
            r#"{{"slot":"reranker","config":{{"base_url":"{}","timeout_secs":120}}}}"#,
            rr_srv.uri()
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "重排探测带 timeout_secs 不答 400：{v}"
    );
    assert_eq!(v["ok"], true, "{v}");
}
