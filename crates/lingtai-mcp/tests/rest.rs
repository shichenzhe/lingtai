//! RestBackend 集成测试（TDD Step 1）：wiremock 模拟 lingtai-serve 的 `/api`
//! 契约，锁定 URL/方法/查询参数与 404→None、5xx→Err 的错误约定。

use lingtai_mcp::{AddMemoryRequest, CaptureEvent, MemoryBackend, RestBackend};
use wiremock::matchers::{body_json, method, path, query_param};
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
