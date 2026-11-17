//! RestBackend 集成测试（TDD Step 1）：wiremock 模拟 lingtai-serve 的 `/api`
//! 契约，锁定 URL/方法/查询参数与 404→None、5xx→Err 的错误约定。

use lingtai_mcp::{AddMemoryRequest, CaptureEvent, MemoryBackend, RestBackend};
use wiremock::matchers::{self, body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 一条完整 MemoryDto JSON（serve 端 to_dto 的投影形状；wire 键统一 `type`）。
fn dto_json(id: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "episodic",
        "scope": "personal:default",
        "title": "冒烟记忆",
        "body": "灵台 M1 冒烟正文",
        "confidence": 0.5,
        "status": "pending",
        "tags": ["smoke"],
        "sources": [],
        "modified_at": "2026-11-15T08:00:00Z",
    })
}

#[tokio::test]
async fn rest_backend_search_and_add() {
    let server = MockServer::start().await;
    // GET /api/search（q= 必传；limit 固定 20 是 trait 契约）→ 200 {"hits":[...]}
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "x"))
        .and(query_param("limit", "20"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": [dto_json("01ARZ3NDEKTSV4RRFFQ69G5FAV")]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // POST /api/memories → 201 + Dto body（请求体 wire 键为 `type`——精确 JSON 匹配：
    // Option 序列化为 null、Vec 为 []，旧实现序列化 `type_` 时此 mock 不命中）
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .and(body_json(serde_json::json!({
            "type": "episodic", "body": "t",
            "title": null, "scope": null, "tags": [], "sources": []
        })))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(dto_json("01JD6WQ0MV7Z2XK5N8YTF3ABCD")),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
    };
    assert_eq!(b.search("x", None, None).await.unwrap().len(), 1);
    let dto = b
        .add(AddMemoryRequest {
            type_: "episodic".into(),
            body: "t".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
        })
        .await
        .unwrap();
    assert_eq!(dto.status, "pending");
}

#[tokio::test]
async fn rest_backend_get_404_is_none() {
    let server = MockServer::start().await;
    // 404 → Ok(None)
    Mock::given(method("GET"))
        .and(path("/api/memories/01NOPE"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"error": "memory 01NOPE not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    // 500 → Err（透出状态码，不静默）
    Mock::given(method("GET"))
        .and(path("/api/memories/01BOOM"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
    };
    assert!(b.get("01NOPE").await.unwrap().is_none());
    let err = b.get("01BOOM").await.unwrap_err();
    assert!(
        err.to_string().contains("500"),
        "错误应携带上游状态码: {err}"
    );
}

#[tokio::test]
async fn rest_backend_get_percent_encodes_id() {
    let server = MockServer::start().await;
    // id 含 `?`：必须作为路径段原样到达（%3F），不得被截成查询串
    Mock::given(method("GET"))
        .and(path("/api/memories/a%3Fb"))
        .respond_with(ResponseTemplate::new(200).set_body_json(dto_json("a?b")))
        .expect(1)
        .mount(&server)
        .await;
    // id 含 `../`：必须整体编码（%2E%2E%2F），不得越出 /api/memories/ 改打 /api/admin
    Mock::given(method("GET"))
        .and(path("/api/memories/%2E%2E%2Fadmin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(dto_json("../admin")))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
    };
    assert_eq!(b.get("a?b").await.unwrap().unwrap().id, "a?b");
    assert_eq!(b.get("../admin").await.unwrap().unwrap().id, "../admin");
}

#[tokio::test]
async fn rest_backend_capture_and_index() {
    let server = MockServer::start().await;
    // POST /api/capture → 204 → Ok(())
    Mock::given(method("POST"))
        .and(path("/api/capture"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    // GET /api/index?scope=&max_lines= → 200 markdown 文本
    Mock::given(method("GET"))
        .and(path("/api/index"))
        .and(query_param("scope", "personal:default"))
        .and(query_param("max_lines", "200"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "- [冒烟记忆] memories/01ARZ3NDEKTSV4RRFFQ69G5FAV · episodic · 2026-11-15\n",
        ))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
    };
    b.capture(CaptureEvent {
        kind: "hook".into(),
        payload: serde_json::json!({"tool": "mem_add"}),
    })
    .await
    .unwrap();
    let view = b.index_view(Some("personal:default"), 200).await.unwrap();
    assert!(
        view.contains("memories/01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        "index 文本原样返回: {view}"
    );
}

// ---- M8-T2：鉴权 token 注入（Bearer / X-Lingtai-Token 双头） ----

#[tokio::test]
async fn rest_backend_injects_bearer_and_x_lingtai_token_headers() {
    let server = MockServer::start().await;
    // mock 仅在双鉴权头齐备时命中：缺任一 → 不匹配（wiremock 未匹配请求
    // 不会得到 200），据此锁定"token 配置 → 每次调用都带凭证"
    Mock::given(method("GET"))
        .and(path("/api/index"))
        .and(query_param("max_lines", "1"))
        .and(self::matchers::header("authorization", "Bearer tok-m8"))
        .and(self::matchers::header("x-lingtai-token", "tok-m8"))
        .respond_with(ResponseTemplate::new(200).set_body_string("- 索引\n"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .and(self::matchers::header("authorization", "Bearer tok-m8"))
        .and(self::matchers::header("x-lingtai-token", "tok-m8"))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(dto_json("01AUTHAUTHAUTHAUTHAUTH01")),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: Some("tok-m8".into()),
    };
    let view = b.index_view(None, 1).await.unwrap();
    assert!(!view.is_empty());
    let dto = b
        .add(AddMemoryRequest {
            type_: "episodic".into(),
            body: "t".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
        })
        .await
        .unwrap();
    assert_eq!(dto.id, "01AUTHAUTHAUTHAUTHAUTH01");
}

#[test]
fn auth_headers_empty_when_no_token_and_never_leak_plaintext_in_default() {
    // 无 token → 空 HeaderMap（鉴权关闭态零变化：不发送任何凭证头）
    assert!(lingtai_mcp::auth_headers(None).is_empty());
    assert!(lingtai_mcp::auth_headers(Some("")).is_empty());
    assert!(lingtai_mcp::auth_headers(Some("   ")).is_empty());
    // 有 token → 双头（Bearer + X-Lingtai-Token 同值）
    let hs = lingtai_mcp::auth_headers(Some("tok-m8"));
    assert_eq!(hs.len(), 2);
    assert_eq!(
        hs.get("authorization").unwrap().to_str().unwrap(),
        "Bearer tok-m8"
    );
    assert_eq!(
        hs.get("x-lingtai-token").unwrap().to_str().unwrap(),
        "tok-m8"
    );
}
