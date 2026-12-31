//! RestBackend 集成测试（TDD Step 1）：wiremock 模拟 lingtai-server 的 `/api`
//! 契约，锁定 URL/方法/查询参数与 404→None、5xx→Err 的错误约定。

use std::sync::Arc;

use lingtai_mcp::{DirectBackend, MemoryAddRequest, MemoryBackend, RestBackend, render_skill_md};
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, ProposalPatch};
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

        timeout: None,
    };
    assert_eq!(b.search("x", None, None).await.unwrap().hits.len(), 1);
    let dto = b
        .add(MemoryAddRequest {
            type_: "episodic".into(),
            body: "t".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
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

        timeout: None,
    };
    assert!(b.get("01NOPE").await.unwrap().is_none());
    let err = b.get("01BOOM").await.unwrap_err();
    assert!(
        err.to_string().contains("500"),
        "错误应携带上游状态码: {err}"
    );
}

/// 静默读口在网关形态经 REST 的静默读 `GET /api/memories/{id}?quiet=true`（授权仍在
/// serve 的 REST 面、次序不变；不刷本行 recency——与直连形态同口径）：中继的请求带
/// `quiet=true`（path 匹配器不看查询串，查询参数另钉）、同样的 404 → None 约定。
#[tokio::test]
async fn rest_backend_get_quiet_relays_single_get() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01ARZQUIET000000000000"))
        .and(query_param("quiet", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(dto_json("01ARZQUIET000000000000")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01NOPE2"))
        .and(query_param("quiet", "true"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"error": "memory 01NOPE2 not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    assert_eq!(
        b.get_quiet("01ARZQUIET000000000000")
            .await
            .unwrap()
            .unwrap()
            .id,
        "01ARZQUIET000000000000"
    );
    assert!(b.get_quiet("01NOPE2").await.unwrap().is_none());
    server.verify().await;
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

        timeout: None,
    };
    assert_eq!(b.get("a?b").await.unwrap().unwrap().id, "a?b");
    assert_eq!(b.get("../admin").await.unwrap().unwrap().id, "../admin");
}

/// 提案目标置顶位只属于 REST 面（审核面 / 详情页的渲染依据）：serve 的单条
/// GET 在提案行上回填该键，rest 网关不透传——MCP 两形态同 wire（direct 恒 None）。
#[tokio::test]
async fn rest_get_does_not_relay_proposal_target_pinned() {
    let server = MockServer::start().await;
    let mut body = dto_json("01ARZ3NDEKTSV4RRFFQ69G5FAV");
    body["proposal_kind"] = serde_json::json!("edit");
    body["proposal_target"] = serde_json::json!("01JD6WQ0MV7Z2XK5N8YTF3ABCD");
    body["proposal_target_pinned"] = serde_json::json!(true);
    Mock::given(method("GET"))
        .and(path("/api/memories/01ARZ3NDEKTSV4RRFFQ69G5FAV"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let got = b.get("01ARZ3NDEKTSV4RRFFQ69G5FAV").await.unwrap().unwrap();
    // 对照：提案两键照常解出（mock 命中、提案行在场——非空锁）
    assert_eq!(got.proposal_kind.as_deref(), Some("edit"));
    assert_eq!(
        got.proposal_target.as_deref(),
        Some("01JD6WQ0MV7Z2XK5N8YTF3ABCD")
    );
    assert_eq!(
        got.proposal_target_pinned, None,
        "rest 网关不透传目标置顶位"
    );
}

/// 另外两个只属 REST 面的随行键同样不透传：`viewer_role`（请求者角色位）与
/// `proposal_applied`（归档提案行的已应用位）在单条 GET 中继上抹掉——MCP 两形态同 wire。
#[tokio::test]
async fn rest_get_does_not_relay_viewer_role_or_proposal_applied() {
    let server = MockServer::start().await;
    let mut body = dto_json("01ARZ3NDEKTSV4RRFFQ69G5FAV");
    body["status"] = serde_json::json!("archived");
    body["proposal_kind"] = serde_json::json!("deprecate");
    body["proposal_target"] = serde_json::json!("01JD6WQ0MV7Z2XK5N8YTF3ABCD");
    body["viewer_role"] = serde_json::json!("reader");
    body["proposal_applied"] = serde_json::json!(true);
    Mock::given(method("GET"))
        .and(path("/api/memories/01ARZ3NDEKTSV4RRFFQ69G5FAV"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let got = b.get("01ARZ3NDEKTSV4RRFFQ69G5FAV").await.unwrap().unwrap();
    // 对照：行照常解出（mock 命中、键在场——非空锁）
    assert_eq!(got.status, "archived");
    assert_eq!(got.proposal_kind.as_deref(), Some("deprecate"));
    assert_eq!(got.viewer_role, None, "rest 网关不透传角色位");
    assert_eq!(got.proposal_applied, None, "rest 网关不透传已应用位");
}

/// 列表中继（置顶段 / 画像段——技能段与到期目录同款）同样抹掉两个随行键：serve 的
/// 列表在每一行上下发 `viewer_role`，网关解码后不得带到 MCP wire 上。
#[tokio::test]
async fn rest_list_relays_strip_the_rest_only_keys() {
    let server = MockServer::start().await;
    let mut row = dto_json("01A");
    row["type"] = serde_json::json!("user");
    row["status"] = serde_json::json!("active");
    row["pinned"] = serde_json::json!(true);
    row["viewer_role"] = serde_json::json!("writer");
    row["proposal_applied"] = serde_json::json!(false);
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([row]))
                .insert_header("X-Total-Count", "1"),
        )
        .expect(2)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let (pinned, total) = b.pinned_fetch(None, 10).await.unwrap();
    assert_eq!((pinned.len(), total), (1, 1), "对照：置顶行照常取回");
    assert!(
        pinned[0].viewer_role.is_none() && pinned[0].proposal_applied.is_none(),
        "置顶段不带两个随行键：{:?}",
        pinned[0]
    );
    let profile = b.profile_fetch(None, 10, false).await.unwrap();
    assert_eq!(profile.len(), 1, "对照：画像行照常取回");
    assert!(
        profile[0].viewer_role.is_none() && profile[0].proposal_applied.is_none(),
        "画像段不带两个随行键：{:?}",
        profile[0]
    );
}

#[tokio::test]
async fn rest_backend_index_view() {
    let server = MockServer::start().await;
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

        timeout: None,
    };
    let view = b.index_view(Some("personal:default"), 200).await.unwrap();
    assert!(
        view.contains("memories/01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        "index 文本原样返回: {view}"
    );
}

#[tokio::test]
async fn rest_pinned_fetch_filters_and_reads_total() {
    let server = MockServer::start().await;
    let mut pinned = dto_json("01A");
    pinned["pinned"] = serde_json::json!(true);
    // 第二条模拟旧服务端：DTO 没有置顶位
    let legacy = dto_json("01B");
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .and(query_param("pinned", "true"))
        .and(query_param("status", "active"))
        .and(query_param("scope", "personal:default"))
        .and(query_param("order", "created_at_asc"))
        .and(query_param("limit", "50"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([pinned, legacy]))
                .insert_header("X-Total-Count", "7"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    let (mems, total) = b.pinned_fetch(Some("personal:default"), 50).await.unwrap();
    assert_eq!(
        mems.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["01A"],
        "没有置顶位的 DTO 被滤掉"
    );
    assert_eq!(total, 7, "总数取 X-Total-Count");
}

/// 旧服务端忽略不认识的查询参数：回的是全部 active 行、DTO 没有置顶位
/// → 过滤后为空，总数按 0 算（免得尾部告知行凭空报「未加载」）。
#[tokio::test]
async fn rest_pinned_fetch_on_legacy_server_is_empty() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([dto_json("01B")]))
                .insert_header("X-Total-Count", "3"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    let (mems, total) = b.pinned_fetch(None, 50).await.unwrap();
    assert!(mems.is_empty());
    assert_eq!(total, 0);
}

/// 响应没带 `X-Total-Count`（或不是数字）：总数回落为过滤后取回的条数。
#[tokio::test]
async fn rest_pinned_fetch_without_total_header_counts_loaded_rows() {
    for header in [None, Some("many")] {
        let server = MockServer::start().await;
        let mut pinned = dto_json("01A");
        pinned["pinned"] = serde_json::json!(true);
        let mut respond = ResponseTemplate::new(200).set_body_json(serde_json::json!([pinned]));
        if let Some(v) = header {
            respond = respond.insert_header("X-Total-Count", v);
        }
        Mock::given(method("GET"))
            .and(path("/api/memories"))
            .respond_with(respond)
            .expect(1)
            .mount(&server)
            .await;
        let b = RestBackend {
            base: reqwest::Url::parse(&server.uri()).unwrap(),
            auth_token: None,
            timeout: None,
        };
        let (mems, total) = b.pinned_fetch(None, 50).await.unwrap();
        assert_eq!(mems.len(), 1, "X-Total-Count: {header:?}");
        assert_eq!(total, 1, "缺头或非数字时总数 = 取回条数（{header:?}）");
    }
}

#[tokio::test]
async fn rest_patch_pinned_sends_only_the_flag() {
    let server = MockServer::start().await;
    let mut pinned = dto_json("01A");
    pinned["pinned"] = serde_json::json!(true);
    Mock::given(method("PATCH"))
        .and(path("/api/memories/01A"))
        .and(body_json(serde_json::json!({ "pinned": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(pinned))
        .expect(1)
        .mount(&server)
        .await;
    // 旧服务端：忽略未知键，原样回一个没有置顶位的 DTO
    Mock::given(method("PATCH"))
        .and(path("/api/memories/01B"))
        .and(body_json(serde_json::json!({ "pinned": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(dto_json("01B")))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    assert!(b.patch_pinned("01A", true).await.unwrap().pinned);
    assert!(
        !b.patch_pinned("01B", true).await.unwrap().pinned,
        "调用方据此报不支持"
    );
}

/// 画像取数缺省不排除置顶行；调用方要求排除时查询串多带 `pinned=false`。
#[tokio::test]
async fn rest_profile_fetch_excludes_pinned_only_on_request() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .expect(2)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    b.profile_fetch(Some("personal:default"), 5, false)
        .await
        .unwrap();
    b.profile_fetch(Some("personal:default"), 5, true)
        .await
        .unwrap();
    let reqs = server.received_requests().await.expect("captured requests");
    let query = |i: usize| reqs[i].url.query().unwrap_or("").to_string();
    assert!(
        !query(0).contains("pinned="),
        "缺省不带 pinned 参数：{}",
        query(0)
    );
    assert!(
        query(1).contains("pinned=false"),
        "要求排除时带 pinned=false：{}",
        query(1)
    );
}

// ---- M31（spec §A4-2/A4-3）：source_view 指针回溯 + memory_get sources_readable ----

use lingtai_mcp::MemServer;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;

/// dto_json 的变体：覆写 scope 与 sources（source_view 的回溯入参面）。
fn mem_json(id: &str, scope: &str, sources: &[&str]) -> serde_json::Value {
    let mut v = dto_json(id);
    v["scope"] = serde_json::json!(scope);
    v["sources"] = serde_json::json!(sources);
    v
}

/// T2 transcripts 端点的响应形状（wire 以 T2 实现为准——元信息键全量带上，
/// 证明真实响应形状可解码；source_view 消费 status/content/truncated/
/// pointer_hash——truncated 必须透传：端点已按 24k 截断的内容恰 24000 字符，
/// 客户端 `> 24k` 重算恒 false）。
fn transcript_json(
    status: &str,
    content: Option<&str>,
    pointer_hash: Option<&str>,
) -> serde_json::Value {
    transcript_json_truncated(status, content, pointer_hash, false)
}

/// [`transcript_json`] 的 truncated 可变形态（端点已截断场景）。
fn transcript_json_truncated(
    status: &str,
    content: Option<&str>,
    pointer_hash: Option<&str>,
    truncated: bool,
) -> serde_json::Value {
    serde_json::json!({
        "status": status,
        "id": "01JDTROWROWROWROWROWROWRO",
        "owner": "default",
        "machine": "mac-1",
        "project": "lingtai",
        "session_id": "s-1",
        "agent": "claude-code",
        "at": "2026-11-22T08:00:00Z",
        "content": content,
        "truncated": truncated,
        "pointer_hash": pointer_hash,
    })
}

/// encode_path_segment 的期望编码（`:` → %3A；字母数字与 `-_` 原样）——
/// 指针必须作为路径段整体到达（T2 端点 axum Path 提取器再解码）。
fn enc(s: &str) -> String {
    s.replace(':', "%3A")
}

#[tokio::test]
async fn rest_source_view_traces_both_pointer_generations_exact() {
    let server = MockServer::start().await;
    let legacy = "lt:t:mac-1:2026-11-15:01JDLEGACYLEGACYLEGACY01";
    let fresh = "lt:t:mac-2:s-2:0123456789abcdef";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-31"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-31",
            "personal:default",
            &[legacy, fresh],
        )))
        .expect(1)
        .mount(&server)
        .await;
    for (ptr, content) in [(legacy, "旧格式行的原文"), (fresh, "新格式行的原文")] {
        Mock::given(method("GET"))
            .and(path(format!("/api/transcripts/{}", enc(ptr))))
            .and(query_param("owner", "default"))
            .respond_with(ResponseTemplate::new(200).set_body_json(transcript_json(
                "exact",
                Some(content),
                None,
            )))
            .expect(1)
            .mount(&server)
            .await;
    }

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-31").await.unwrap().expect("记忆在场");
    // memory brief：四键投影（body/status 等全量 DTO 键不进聚合）
    assert_eq!(r.memory.id, "m-31");
    assert_eq!(r.memory.type_, "episodic");
    assert_eq!(r.memory.scope, "personal:default");
    assert_eq!(r.memory.title.as_deref(), Some("冒烟记忆"));
    // 两代指针逐条 exact：原文在场、无 note / pointer_hash
    assert_eq!(r.sources.len(), 2);
    assert_eq!(r.sources[0].pointer, legacy);
    assert_eq!(r.sources[0].status, "exact");
    assert_eq!(r.sources[0].content.as_deref(), Some("旧格式行的原文"));
    assert_eq!(r.sources[0].truncated, Some(false));
    assert_eq!(r.sources[1].pointer, fresh);
    assert_eq!(r.sources[1].status, "exact");
    assert_eq!(r.sources[1].content.as_deref(), Some("新格式行的原文"));
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["memory"]["type"], "episodic", "brief wire 键统一 type");
    assert!(v["memory"].get("body").is_none(), "brief 不携带 body");
    for e in v["sources"].as_array().unwrap() {
        assert!(e.get("note").is_none(), "exact 无 note: {e}");
        assert!(
            e.get("pointer_hash").is_none(),
            "exact 无 pointer_hash: {e}"
        );
    }
    server.verify().await;
}

#[tokio::test]
async fn rest_source_view_changed_hash_returns_current_row_with_note() {
    let server = MockServer::start().await;
    let stale = "lt:t:mac-1:s-1:1111222233334444";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-c"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-c",
            "personal:default",
            &[stale],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(stale))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(transcript_json(
            "changed",
            Some("v2 重写后的当前原文"),
            Some("1111222233334444"),
        )))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-c").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].status, "changed");
    assert_eq!(
        r.sources[0].content.as_deref(),
        Some("v2 重写后的当前原文"),
        "changed 如实返回当前最新行（不静默对照）"
    );
    assert_eq!(
        r.sources[0].pointer_hash.as_deref(),
        Some("1111222233334444")
    );
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("已非编码时原文") && note.contains("哈希"),
        "changed note 须标注已非原文与哈希不匹配: {note}"
    );
}

/// missing（200 无行）与端点 404（owner 门/行不存在）都归 status=missing，
/// 但 note 各给一句（T2 评审裁定：missing≠404 语义须在文案显式说明防误读）。
#[tokio::test]
async fn rest_source_view_missing_and_endpoint_404_carry_distinct_notes() {
    let server = MockServer::start().await;
    let gone = "lt:t:mac-g:s-g:aaaabbbbccccdddd";
    let foreign = "lt:t:mac-f:2026-11-01:01JDFOREIGNFOREIGN000";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-m"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-m",
            "personal:default",
            &[gone, foreign],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(gone))))
        .and(query_param("owner", "default"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(transcript_json("missing", None, None)),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(foreign))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
            "error": format!("transcript {foreign} not found")
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-m").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.status, "missing");
        assert!(e.content.is_none(), "missing 不携带内容");
    }
    let v = serde_json::to_value(&r).unwrap();
    let gone_note = v["sources"][0]["note"].as_str().unwrap();
    let foreign_note = v["sources"][1]["note"].as_str().unwrap();
    assert!(
        gone_note.contains("missing")
            && gone_note.contains("而非错误")
            && gone_note.contains("不同义"),
        "解析无行的 note 须显式说明 missing≠404 语义: {gone_note}"
    );
    assert!(
        foreign_note.contains("404") && foreign_note.contains("不一致"),
        "端点 404 的 note 须显式归因 owner 门/行不存在: {foreign_note}"
    );
    assert_ne!(gone_note, foreign_note);
    for e in v["sources"].as_array().unwrap() {
        assert!(e.get("content").is_none(), "missing 的 content 键缺席");
        assert_eq!(e["truncated"], false);
    }
}

/// M83（R-M83-6）purged DTO 双分支（trace_pointer 的 `("purged", _)` 匹配
/// 臂）：①服务端回 `{"status":"purged","purged_at":...}` → 占位 note 含该
/// 清理时刻；②purged_at 缺席的 purged DTO（服务端契约必带——缺席仍给
/// 占位不炸聚合）→ 回退 "unknown" 时刻。两分支均 status=purged、无原文。
#[tokio::test]
async fn rest_source_view_purged_dto_carries_time_and_unknown_fallback() {
    let server = MockServer::start().await;
    let gone = "lt:t:mac-1:s-1:aaaabbbbccccdddd";
    let bare = "lt:t:mac-2:2026-11-01:01JDPURGEDPURGED0000P";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-p83"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-p83",
            "personal:default",
            &[gone, bare],
        )))
        .expect(1)
        .mount(&server)
        .await;
    let purged_at = "2026-01-01T00:00:00Z";
    let mut with_at = transcript_json("purged", None, None);
    with_at["purged_at"] = serde_json::json!(purged_at);
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(gone))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(with_at))
        .expect(1)
        .mount(&server)
        .await;
    // purged_at 缺席的 purged DTO：回退 "unknown"（解码漂移不成立——
    // 占位而非 Infra 炸聚合）
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(bare))))
        .and(query_param("owner", "default"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(transcript_json("purged", None, None)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-p83").await.unwrap().expect("记忆在场");
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.status, "purged", "tombstone 占位: {}", e.pointer);
        assert!(e.content.is_none(), "占位不携带原文: {}", e.pointer);
    }
    let v = serde_json::to_value(&r).unwrap();
    let note_at = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note_at.contains("已过保留期") && note_at.contains(purged_at),
        "purged_at 在场：note 含保留期语义与清理时刻: {note_at}"
    );
    let note_bare = v["sources"][1]["note"].as_str().unwrap();
    assert!(
        note_bare.contains("已过保留期") && note_bare.contains("unknown"),
        "purged_at 缺席：回退 unknown 时刻（不炸聚合）: {note_bare}"
    );
    assert_ne!(note_at, note_bare, "两分支文案须可区分");
    for e in v["sources"].as_array().unwrap() {
        assert!(e.get("content").is_none(), "purged 的 content 键缺席");
    }
    server.verify().await;
}

/// team scope（R-M31-5）：无 personal owner 可定位会话行——不出回溯 HTTP，
/// 指针标 missing + 说明文案。
#[tokio::test]
async fn rest_source_view_team_scope_marks_missing_without_http_trace() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-t"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-t",
            "team:eng",
            &["lt:t:mac-1:s-1:0123456789abcdef"],
        )))
        .expect(1)
        .mount(&server)
        .await;
    // 任何 transcripts 回溯都不得发生（expect(0) + verify 钉死）
    Mock::given(method("GET"))
        .and(path(
            "/api/transcripts/lt%3At%3Amac-1%3As-1%3A0123456789abcdef",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(transcript_json(
            "exact",
            Some("x"),
            None,
        )))
        .expect(0)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-t").await.unwrap().unwrap();
    assert_eq!(r.memory.scope, "team:eng");
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].status, "missing");
    assert!(r.sources[0].content.is_none());
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("team scope") && note.contains("暂不支持"),
        "team scope note 文案: {note}"
    );
    server.verify().await;
}

/// 记忆不在场：沿 memory_get 的 404 → None 契约（不 Err）。
#[tokio::test]
async fn rest_source_view_unknown_memory_is_none() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-x"))
        .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
            "error": "memory m-x not found"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    assert!(b.source("m-x").await.unwrap().is_none());
}

/// 端点 truncated 标记必须透传：端点已按 24k 截断的正文恰 24000 字符，
/// 客户端本地 `> 24k` 重算恒 false——丢标记会让 Agent 误以为拿到全文。
#[tokio::test]
async fn rest_source_view_passes_through_endpoint_truncation_flag() {
    let server = MockServer::start().await;
    let ptr = "lt:t:mac-1:s-big:0123456789abcdef";
    // 服务端已截断：返回恰 24000 字符 + truncated=true
    let cut: String = "字".repeat(24_000);
    Mock::given(method("GET"))
        .and(path("/api/memories/m-big"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-big",
            "personal:default",
            &[ptr],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(ptr))))
        .and(query_param("owner", "default"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(transcript_json_truncated(
                "exact",
                Some(&cut),
                None,
                true,
            )),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-big").await.unwrap().unwrap();
    assert_eq!(r.sources[0].status, "exact");
    assert_eq!(r.sources[0].content.as_deref(), Some(cut.as_str()));
    assert_eq!(
        r.sources[0].truncated,
        Some(true),
        "端点截断标记必须透传（恰 24000 字符本地重算不出）"
    );
}

/// memory_get 的 sources_readable 键（spec §A4-3，additive——R-M31-4；
/// R-M34-5 扩两类指针）三态：有 `lt:t:` 指针 → true；仅 `lt:e:`（semantic
/// 升格产物形态）→ true（M34 新）；非指针 source → false。原 DTO 键共存。
#[tokio::test]
async fn rest_memory_get_reports_sources_readable_over_wire() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-ptr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-ptr",
            "personal:default",
            &["lt:t:mac-1:s-1:0123456789abcdef"],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-lte"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(semantic_json("m-lte", &["lt:e:01ORIGORIGORIGORIGORIGORIG"])),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-plain"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-plain",
            "personal:default",
            &["chat:42", "lt:file:notes/x.md"],
        )))
        .expect(1)
        .mount(&server)
        .await;

    let backend = Arc::new(RestBackend {
        base: reqwest::Url::parse(&server.uri())?,
        auth_token: None,

        timeout: None,
    });
    let ms = MemServer::new(backend, "personal:default");
    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        ms.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // M94-T1：rmcp 3.12 CallToolRequestParams #[non_exhaustive] → 构造器
    // new().with_arguments()，args 闭包随之去 Option 壳（断言零改动）
    let args = |id: &str| serde_json::json!({"id": id}).as_object().unwrap().clone();
    let got = client
        .call_tool(CallToolRequestParams::new("memory_get").with_arguments(args("m-ptr")))
        .await?;
    let v = got.structured_content.expect("memory_get 结构化输出");
    assert_eq!(v["sources_readable"], true, "lt:t: 指针在场 → true: {v}");
    assert_eq!(v["type"], "episodic", "additive 键与原 DTO 键共存");

    let got = client
        .call_tool(CallToolRequestParams::new("memory_get").with_arguments(args("m-lte")))
        .await?;
    let v = got.structured_content.expect("memory_get 结构化输出");
    assert_eq!(
        v["sources_readable"], true,
        "仅 lt:e: 指针（semantic 升格产物）→ true（R-M34-5 两类指针任一）: {v}"
    );

    let got = client
        .call_tool(CallToolRequestParams::new("memory_get").with_arguments(args("m-plain")))
        .await?;
    let v = got.structured_content.expect("memory_get 结构化输出");
    assert_eq!(v["sources_readable"], false, "非指针 source → false: {v}");

    client.cancel().await?;
    server_handle.await??;
    server.verify().await;
    Ok(())
}

// ---- M34（R-M34-1..4）：source_view 扩 lt:e: 簇指针（T2→T1 下钻） ----

/// 升格产物形态的持有记忆 JSON：semantic + sources 携指针。
fn semantic_json(id: &str, sources: &[&str]) -> serde_json::Value {
    let mut v = mem_json(id, "personal:default", sources);
    v["type"] = serde_json::json!("semantic");
    v["title"] = serde_json::json!("T2 语义");
    v
}

/// lt:e: 原件行 JSON（GET /api/memories/{id} 的应答——serve get 无 status
/// 滤，archived 亦 200 放行）。
fn original_json(id: &str, status: &str, body: &str, title: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "episodic",
        "scope": "personal:default",
        "title": title,
        "body": body,
        "confidence": 0.8,
        "status": status,
        "tags": [],
        "sources": [],
        "modified_at": "2026-11-22T08:00:00Z",
    })
}

/// lt:e: 命中 active 原件（rest 形态）：GET /api/memories/{id} 取行 →
/// kind=memory 条目；excerpt = body 前 200 chars（字符边界）。
#[tokio::test]
async fn rest_source_view_lte_resolves_active_original() {
    let server = MockServer::start().await;
    let body: String = "字".repeat(250);
    Mock::given(method("GET"))
        .and(path("/api/memories/m-34"))
        .respond_with(ResponseTemplate::new(200).set_body_json(semantic_json(
            "m-34",
            &["lt:e:01ACTIVEACTIVEACTIVEACTIVE01"],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01ACTIVEACTIVEACTIVEACTIVE01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(original_json(
            "01ACTIVEACTIVEACTIVEACTIVE01",
            "active",
            &body,
            Some("T1 原件"),
        )))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-34").await.unwrap().expect("记忆在场");
    assert_eq!(r.sources.len(), 1);
    let e = &r.sources[0];
    assert_eq!(e.kind, "memory");
    assert_eq!(e.pointer, "lt:e:01ACTIVEACTIVEACTIVEACTIVE01");
    assert_eq!(e.id.as_deref(), Some("01ACTIVEACTIVEACTIVEACTIVE01"));
    assert_eq!(e.type_.as_deref(), Some("episodic"));
    assert_eq!(e.title.as_deref(), Some("T1 原件"));
    assert_eq!(e.status, "active");
    let excerpt = e.excerpt.as_deref().unwrap();
    assert_eq!(excerpt.chars().count(), 200, "excerpt 钳到 200 chars");
    assert!(excerpt.chars().all(|c| c == '字'), "字符边界不切碎 UTF-8");
    let v = serde_json::to_value(&r).unwrap();
    let e = &v["sources"][0];
    let mut keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "excerpt", "id", "kind", "pointer", "scope", "status", "title", "type"
        ]
    );
    server.verify().await;
}

/// 升格场景（M30 同轮归档）：archived 原件经 GET /api/memories/{id} 仍
/// 200 放行（R-M34-2）→ status=archived 如实透出。
#[tokio::test]
async fn rest_source_view_lte_resolves_archived_original() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-34a"))
        .respond_with(ResponseTemplate::new(200).set_body_json(semantic_json(
            "m-34a",
            &[
                "lt:e:01ARCHIVEARCHIVEARCHIVEAR01",
                "lt:e:01ARCHIVEARCHIVEARCHIVEAR02",
            ],
        )))
        .expect(1)
        .mount(&server)
        .await;
    for (id, title) in [
        ("01ARCHIVEARCHIVEARCHIVEAR01", None),
        ("01ARCHIVEARCHIVEARCHIVEAR02", Some("乙标题")),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/api/memories/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(original_json(
                id,
                "archived",
                "已归档原件的正文。",
                title,
            )))
            .expect(1)
            .mount(&server)
            .await;
    }

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-34a").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.kind, "memory");
        assert_eq!(e.status, "archived", "archived 可达且如实（R-M34-2）");
        assert!(e.excerpt.is_some());
    }
    let v = serde_json::to_value(&r).unwrap();
    assert!(v["sources"][0].get("title").is_none(), "无 title 键缺席");
    assert_eq!(v["sources"][1]["title"], "乙标题");
    server.verify().await;
}

/// 无行 missing：端点 404 → missing + note（missing≠404 语义说明），
/// id/excerpt 缺席。
#[tokio::test]
async fn rest_source_view_lte_missing_row_carries_note() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-34m"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(semantic_json("m-34m", &["lt:e:01GONEGONEGONEGONEGONEGO"])),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01GONEGONEGONEGONEGONEGO"))
        .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
            "error": "memory 01GONEGONEGONEGONEGONEGO not found"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-34m").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    let e = &r.sources[0];
    assert_eq!(e.kind, "memory");
    assert_eq!(e.status, "missing");
    assert!(e.id.is_none() && e.excerpt.is_none());
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("missing") && note.contains("而非错误"),
        "missing note 须显式说明语义: {note}"
    );
    let mut keys: Vec<&str> = v["sources"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["kind", "note", "pointer", "status"]);
    server.verify().await;
}

/// 空 id 残形（`lt:e:` 无 id 段）跳过不进聚合（T1 评审 Low 钉死）：
/// 与 dream reconcile 同款跳过口径——不出 `/api/memories/` 空段 GET
/// （mock 未挂该路径，若误发即 unmatched 失败），sources 聚合为空。
#[tokio::test]
async fn rest_source_view_lte_empty_id_residue_skipped() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-34e"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(semantic_json("m-34e", &["lt:e:", "chat:42"])),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-34e").await.unwrap().unwrap();
    assert!(
        r.sources.is_empty(),
        "空 id 残形跳过不进聚合（不出 missing 条目）: {:?}",
        r.sources
    );
    server.verify().await;
}

/// 混排：lt:t: + lt:e: + 无关 source（chat:）——两类条目齐返、序保持、
/// 无关不进聚合；lt:e: 条目不递归。
#[tokio::test]
async fn rest_source_view_mixed_kinds_return_both_entries() {
    let server = MockServer::start().await;
    let fresh = "lt:t:mac-2:s-2:0123456789abcdef";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-34x"))
        .respond_with(ResponseTemplate::new(200).set_body_json(semantic_json(
            "m-34x",
            &[fresh, "chat:42", "lt:e:01ORIGORIGORIGORIGORIGORIG"],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(fresh))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(transcript_json(
            "exact",
            Some("T0 会话原文"),
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01ORIGORIGORIGORIGORIGORIG"))
        .respond_with(ResponseTemplate::new(200).set_body_json(original_json(
            "01ORIGORIGORIGORIGORIGORIG",
            "active",
            "T1 原件正文（自身还有下层指针）。",
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-34x").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 2, "chat: 无关 source 不进聚合");
    assert_eq!(r.sources[0].kind, "transcript");
    assert_eq!(r.sources[0].status, "exact");
    assert_eq!(r.sources[0].content.as_deref(), Some("T0 会话原文"));
    assert_eq!(r.sources[1].kind, "memory");
    assert_eq!(
        r.sources[1].id.as_deref(),
        Some("01ORIGORIGORIGORIGORIGORIG")
    );
    assert_eq!(r.sources[1].status, "active");
    assert!(r.sources[1].content.is_none(), "不递归：无 content 键");
    server.verify().await;
}

/// 零漂移（M34 全局约束 + R-M34-4）：无 lt:e: sources 的响应按 additive 后
/// 新 schema 不变——lt:t: 条目仅多 `kind: "transcript"` 单键。
#[tokio::test]
async fn rest_source_view_lt_t_only_shape_unchanged_except_kind() {
    let server = MockServer::start().await;
    let ptr = "lt:t:mac-z:s-z:0123456789abcdef";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-34z"))
        .respond_with(ResponseTemplate::new(200).set_body_json(semantic_json("m-34z", &[ptr])))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(ptr))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(transcript_json(
            "exact",
            Some("零漂移基线原文"),
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-34z").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    let v = serde_json::to_value(&r).unwrap();
    let e = &v["sources"][0];
    assert_eq!(e["kind"], "transcript", "additive 单键");
    let mut keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["content", "kind", "pointer", "status", "truncated"]
    );
    server.verify().await;
}

// ---- M41（R-M41-1）：source_view 毒指针 per-entry 错误隔离 ----

/// 基础设施失败（5xx）按指针隔离：一条 5xx 毒指针 + 一条正常指针 →
/// 聚合 Ok（整体 200）且 kind=error entry 与 exact entry 并存；error
/// entry wire 形恰 `{kind, pointer, error}`（无 status/content——回溯
/// 失败非指针解析结果），error 消息携带上游状态码与响应体。
#[tokio::test]
async fn rest_source_view_infra_5xx_isolated_as_error_entry() {
    let server = MockServer::start().await;
    let poison = "lt:t:mac-p:s-poison:0000000000000000";
    let fresh = "lt:t:mac-2:s-2:0123456789abcdef";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-41"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-41",
            "personal:default",
            &[poison, fresh],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(poison))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom-upstream"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(fresh))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(transcript_json(
            "exact",
            Some("正常指针的原文"),
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-41").await.unwrap().expect("毒指针不炸整聚合");
    assert_eq!(r.sources.len(), 2, "error entry 与正常 entry 并存");
    assert_eq!(r.sources[0].kind, "error");
    assert_eq!(r.sources[0].pointer, poison);
    let v = serde_json::to_value(&r).unwrap();
    let e0 = &v["sources"][0];
    let err = e0["error"].as_str().unwrap();
    assert!(
        err.contains("500") && err.contains("boom-upstream"),
        "error 消息携带上游状态码与响应体: {err}"
    );
    let mut keys: Vec<&str> = e0.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["error", "kind", "pointer"],
        "error entry 恰三键（无 status/content——回溯失败非解析结果）"
    );
    assert_eq!(r.sources[1].kind, "transcript");
    assert_eq!(r.sources[1].status, "exact", "其余 entry 不受毒指针污染");
    assert_eq!(r.sources[1].content.as_deref(), Some("正常指针的原文"));
    server.verify().await;
}

/// 基础设施失败（解码漂移）同隔离：200 应答 status/content 组合非法
/// （exact 无 content）→ error entry，聚合仍 Ok。
#[tokio::test]
async fn rest_source_view_decode_drift_isolated_as_error_entry() {
    let server = MockServer::start().await;
    let drift = "lt:t:mac-d:s-d:1111111111111111";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-41d"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-41d",
            "personal:default",
            &[drift],
        )))
        .expect(1)
        .mount(&server)
        .await;
    // exact 却无 content（契约漂移）——旧口径整聚合 Err，M41 起折 error entry
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(drift))))
        .and(query_param("owner", "default"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"status": "exact", "truncated": false})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b
        .source("m-41d")
        .await
        .unwrap()
        .expect("解码漂移不炸整聚合");
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].kind, "error");
    let v = serde_json::to_value(&r).unwrap();
    let err = v["sources"][0]["error"].as_str().unwrap();
    assert!(
        err.contains("unexpected status/content pair"),
        "解码漂移的归因文案: {err}"
    );
}

/// （M41 T1 评审 Med）error entry 消息保留**完整 anyhow 因果链**：解码
/// 失败的最外层 context（decode …）与根因（serde 缺必填字段等）都得在场
/// ——`to_string()` 只剩最外层 context 会丢根因，须以 `{e:#}` 交替格式
/// 全链透传。
#[tokio::test]
async fn rest_source_view_error_entry_carries_root_cause_chain() {
    let server = MockServer::start().await;
    let ptr = "lt:t:mac-r:s-r:2222222222222222";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-41r"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-41r",
            "personal:default",
            &[ptr],
        )))
        .expect(1)
        .mount(&server)
        .await;
    // 200 + 合法 JSON 但缺必填 `status` 字段 → reqwest 解码失败，根因是
    // serde 的 missing field 错误（链尾）
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(ptr))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "truncated": false
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b
        .source("m-41r")
        .await
        .unwrap()
        .expect("解码失败不炸整聚合");
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].kind, "error");
    let v = serde_json::to_value(&r).unwrap();
    let err = v["sources"][0]["error"].as_str().unwrap();
    assert!(
        err.contains("decode") && err.contains("missing field `status`"),
        "error 消息携带完整 anyhow 链（context 层 decode + serde 根因）: {err}"
    );
}

/// lt:e: 分径同款：子取原件 5xx → error entry，另一条正常 lt:e: →
/// kind=memory 条目并存（不递归口径不变）。
#[tokio::test]
async fn rest_source_view_lte_infra_5xx_isolated_as_error_entry() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-41e"))
        .respond_with(ResponseTemplate::new(200).set_body_json(semantic_json(
            "m-41e",
            &[
                "lt:e:01BOOMBOOMBOOMBOOMBOOMBO",
                "lt:e:01ORIGORIGORIGORIGORIGORIG",
            ],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01BOOMBOOMBOOMBOOMBOOMBO"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01ORIGORIGORIGORIGORIGORIG"))
        .respond_with(ResponseTemplate::new(200).set_body_json(original_json(
            "01ORIGORIGORIGORIGORIGORIG",
            "active",
            "好原件的正文。",
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b
        .source("m-41e")
        .await
        .unwrap()
        .expect("毒簇指针不炸整聚合");
    assert_eq!(r.sources.len(), 2);
    assert_eq!(r.sources[0].kind, "error");
    assert_eq!(r.sources[0].pointer, "lt:e:01BOOMBOOMBOOMBOOMBOOMBO");
    let v = serde_json::to_value(&r).unwrap();
    let err = v["sources"][0]["error"].as_str().unwrap();
    assert!(err.contains("500"), "error 消息携带上游状态码: {err}");
    assert_eq!(r.sources[1].kind, "memory");
    assert_eq!(
        r.sources[1].id.as_deref(),
        Some("01ORIGORIGORIGORIGORIGORIG")
    );
    assert_eq!(r.sources[1].status, "active");
    server.verify().await;
}

/// 403 回归锁（R-M41-1 / M34 doctrine）：越权信号不吞——transcripts 端点
/// 403 仍硬 Err 整聚合（同聚合内已有好指针成功也不救）。
#[tokio::test]
async fn rest_source_view_403_remains_hard_error() {
    let server = MockServer::start().await;
    let fresh = "lt:t:mac-2:s-2:0123456789abcdef";
    let cross = "lt:t:mac-f:2026-11-01:01JDCROSSCROSSCROSS01";
    // 好指针在前（先成功回溯）——其后 403 仍须炸整聚合
    Mock::given(method("GET"))
        .and(path("/api/memories/m-43"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-43",
            "personal:default",
            &[fresh, cross],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(fresh))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(200).set_body_json(transcript_json(
            "exact",
            Some("好指针的原文"),
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(cross))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": "forbidden"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let err = b
        .source("m-43")
        .await
        .expect_err("403 越权仍硬 Err（不折 error entry）");
    assert!(
        err.to_string().contains("403"),
        "错误消息携带上游 403: {err}"
    );
    server.verify().await;
}

/// 404 回归锁：端点 404 仍落 missing entry（owner 门归因文案），不落
/// error entry（missing=指针解析结果非错误——M34 口径）。
#[tokio::test]
async fn rest_source_view_404_still_missing_entry() {
    let server = MockServer::start().await;
    let gone = "lt:t:mac-f:2026-11-01:01JDGONEGONEGONE0001";
    Mock::given(method("GET"))
        .and(path("/api/memories/m-44"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "m-44",
            "personal:default",
            &[gone],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{}", enc(gone))))
        .and(query_param("owner", "default"))
        .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
            "error": "transcript not found"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-44").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].kind, "transcript");
    assert_eq!(
        r.sources[0].status, "missing",
        "404 仍 missing（不落 error entry）"
    );
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(note.contains("404"), "owner 门归因文案保持: {note}");
    assert!(v["sources"][0].get("error").is_none());
}

/// 聚合边界回归锁：隔离只及单指针——持有记忆行本体获取失败（5xx）仍
/// 整 Err（无 row 即无聚合，目标行不属 per-pointer 隔离面）。
#[tokio::test]
async fn rest_source_view_target_row_5xx_stays_hard_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-45"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .expect(1)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    assert!(
        b.source("m-45").await.is_err(),
        "目标记忆行 5xx 仍整 Err（非 per-pointer 面）"
    );
}

// ---- M44（R-M44-8）：source_view 记忆指针族扩展 lt:promote:/lt:generalize: ----

/// M44 晋升/泛化产物形态的持有记忆 JSON：semantic + 目标库 scope
/// （project:/team:）+ sources 携指针。
fn promoted_json(id: &str, scope: &str, sources: &[&str]) -> serde_json::Value {
    let mut v = mem_json(id, scope, sources);
    v["type"] = serde_json::json!("semantic");
    v["title"] = serde_json::json!("M44 语义");
    v
}

/// lt:promote:/lt:generalize: 命中原件（rest 形态）：GET /api/memories/{id}
/// 取行 → kind=memory 条目（与 lt:e: 同径同形——archived 放行、不递归、
/// excerpt 200 chars）；持有记忆在 project scope（记忆指针族解析 scope
/// 无关——非 personal scope 不落 lt:t: 的 missing 分流）。
#[tokio::test]
async fn rest_source_view_promote_pointer_resolves_original() {
    let server = MockServer::start().await;
    let body: String = "字".repeat(250);
    Mock::given(method("GET"))
        .and(path("/api/memories/m-44p"))
        .respond_with(ResponseTemplate::new(200).set_body_json(promoted_json(
            "m-44p",
            "project:lingtai",
            &[
                "lt:promote:01PROMPROMPROMPROMPROM01",
                "lt:generalize:01GENGENGENGENGENGEN01",
            ],
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01PROMPROMPROMPROMPROM01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(original_json(
            "01PROMPROMPROMPROMPROM01",
            "active",
            &body,
            Some("个人库原件"),
        )))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01GENGENGENGENGENGEN01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(original_json(
            "01GENGENGENGENGENGEN01",
            "archived",
            "项目库原件的正文。",
            None,
        )))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-44p").await.unwrap().expect("记忆在场");
    assert_eq!(r.memory.scope, "project:lingtai");
    assert_eq!(r.sources.len(), 2);
    let e = &r.sources[0];
    assert_eq!(e.kind, "memory");
    assert_eq!(e.pointer, "lt:promote:01PROMPROMPROMPROMPROM01");
    assert_eq!(e.id.as_deref(), Some("01PROMPROMPROMPROMPROM01"));
    assert_eq!(e.type_.as_deref(), Some("episodic"));
    assert_eq!(e.title.as_deref(), Some("个人库原件"));
    assert_eq!(e.status, "active");
    let excerpt = e.excerpt.as_deref().unwrap();
    assert_eq!(excerpt.chars().count(), 200, "excerpt 钳到 200 chars");
    assert!(excerpt.chars().all(|c| c == '字'), "字符边界不切碎 UTF-8");
    assert_eq!(r.sources[1].kind, "memory");
    assert_eq!(r.sources[1].pointer, "lt:generalize:01GENGENGENGENGENGEN01");
    assert_eq!(
        r.sources[1].status, "archived",
        "archived 原件可达（R-M34-2 延展），状态如实"
    );
    assert!(r.sources[1].content.is_none(), "不递归：无 content 键");
    server.verify().await;
}

/// lt:promote:/lt:generalize: 缺行：GET /api/memories/{id} 404 →
/// memory_missing + note（missing≠404 语义同款），id/excerpt 缺席，wire
/// 恰 {kind, note, pointer, status}。
#[tokio::test]
async fn rest_source_view_promote_missing_row_carries_note() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/m-44m"))
        .respond_with(ResponseTemplate::new(200).set_body_json(promoted_json(
            "m-44m",
            "team:eng",
            &[
                "lt:promote:01GONEGONEGONEGONEGONEGO",
                "lt:generalize:01VANISHVANISHVANISHVAN01",
            ],
        )))
        .expect(1)
        .mount(&server)
        .await;
    for id in ["01GONEGONEGONEGONEGONEGO", "01VANISHVANISHVANISHVAN01"] {
        Mock::given(method("GET"))
            .and(path(format!("/api/memories/{id}")))
            .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
                "error": format!("memory {id} not found")
            })))
            .expect(1)
            .mount(&server)
            .await;
    }

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let r = b.source("m-44m").await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.kind, "memory");
        assert_eq!(e.status, "missing");
        assert!(e.id.is_none() && e.excerpt.is_none());
    }
    let v = serde_json::to_value(&r).unwrap();
    for e in v["sources"].as_array().unwrap() {
        let note = e["note"].as_str().unwrap();
        assert!(
            note.contains("missing") && note.contains("而非错误"),
            "missing note 须显式说明语义: {note}"
        );
        let mut keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["kind", "note", "pointer", "status"]);
    }
    server.verify().await;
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

        timeout: None,
    };
    let view = b.index_view(None, 1).await.unwrap();
    assert!(!view.is_empty());
    let dto = b
        .add(MemoryAddRequest {
            type_: "episodic".into(),
            body: "t".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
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

// ---- M47 T3（spec 2026-11-24）：memory_search graph_hits additive（rest 面中继）----

/// rest 面 = REST `/api/search` 响应的 graph_hits 键中继：服务端出键 →
/// 透传；旧服务端/无匹配（键缺席）→ 空（wire additive 不破既有）。
#[tokio::test]
async fn rest_search_relays_graph_hits_additive() {
    let server = MockServer::start().await;
    // 服务端带 graph_hits（enabled + 有匹配的 serve 形态）
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "postgresql"))
        .and(query_param("scope", "personal:hjx"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": [dto_json("01GRAPHGRAPHGRAPHGRAPH000001")],
            "graph_hits": [{
                "src_name": "lingtai",
                "predicate": "依赖",
                "dst_name": "postgresql",
                "source_memory_id": "01MEMEMEMEMEMEMEMEMEMEMEMEMEM1",
                "src_status": "active"
            }]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // 旧形态：无 graph_hits 键（disabled / 无匹配 / 旧版 serve）
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "nomatch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": []
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let out = b
        .search("postgresql", None, Some("personal:hjx".into()))
        .await
        .unwrap();
    assert_eq!(out.hits.len(), 1);
    let gh = out.graph_hits.as_ref().expect("服务端键中继");
    assert_eq!(gh.len(), 1);
    assert_eq!(gh[0].src_name, "lingtai");
    assert_eq!(gh[0].predicate, "依赖");
    assert_eq!(gh[0].dst_name, "postgresql");
    assert_eq!(gh[0].src_status, "active");

    let out = b.search("nomatch", None, None).await.unwrap();
    assert!(out.hits.is_empty());
    assert!(out.graph_hits.is_none(), "键缺席 → None（additive 不破旧）");
}

// ---- M91 T4（spec 2026-11-29 §1.2）：memory_search transcript_hits additive（rest 面中继）----

/// rest 面 = REST `/api/search` 响应的 transcript_hits 键中继（graph_hits
/// 同款）：服务端出键（渲染后 DTO——snippet 已是 `<past_conversation>`
/// 框架文本）→ 透传；键缺席（disabled / 无匹配 / 旧版 serve）→ None，
/// 序列化层无键（brief 原式断言——additive 不破既有 wire）。
#[tokio::test]
async fn rest_search_relays_transcript_hits_additive() {
    let server = MockServer::start().await;
    // 服务端带 transcript_hits（transcript_enabled + 有命中的 serve 形态；
    // snippet 为渲染产物——框架标签 + 日期前缀 + 相对标注）
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "蓝绿发布"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": [dto_json("01TRANSCRANSCRANSCRANSCRANS0001")],
            "transcript_hits": [{
                "id": "01SEGTSEGTSEGTSEGTSEGTSEGTSEGTS1",
                "session_id": "conv-42-w003",
                "score": 0.0328,
                "at": "2023-06-16T05:00:00Z",
                "agent": "claude-code",
                "project": "p",
                "snippet": "<past_conversation index=\"1\">[16 June 2023 (Friday)] we discussed this yesterday [i.e. 15 June 2023]</past_conversation>"
            }]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // 旧形态：无 transcript_hits 键（disabled / 无匹配 / 旧版 serve）
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "nomatch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": []
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let out = b.search("蓝绿发布", None, None).await.unwrap();
    assert_eq!(out.hits.len(), 1);
    let th = out.transcript_hits.as_ref().expect("服务端键中继");
    assert_eq!(th.len(), 1);
    // 结构化字段原值（DTO 不重渲染——rest 面纯中继）
    assert_eq!(th[0].session_id, "conv-42-w003");
    assert_eq!(th[0].at, "2023-06-16T05:00:00Z");
    assert_eq!(th[0].agent, "claude-code");
    assert_eq!(th[0].project, "p");
    // snippet = 渲染产物直通（框架标签形态）
    assert!(
        th[0]
            .snippet
            .starts_with("<past_conversation index=\"1\">[16 June 2023 (Friday)]"),
        "渲染产物直通：{}",
        th[0].snippet
    );
    assert!(th[0].snippet.ends_with("</past_conversation>"));
    assert!(th[0].adjacent.is_empty(), "服务端未随附邻段：键缺席中继");

    // 键缺席 → None；序列化层无 transcript_hits 键（缺省部署 wire 零漂移）
    let out = b.search("nomatch", None, None).await.unwrap();
    assert!(out.hits.is_empty());
    assert!(
        out.transcript_hits.is_none(),
        "键缺席 → None（additive 不破旧）"
    );
    let json = serde_json::to_value(&out).unwrap();
    assert!(
        json.get("transcript_hits").is_none(),
        "disabled 形态实例序列化无键：{json}"
    );
    assert!(json.get("graph_hits").is_none(), "graph_hits 同款缺席");
}

// ---- M51：propose_edit/propose_deprecate 中继（wiremock 契约锁定） ----

/// RestBackend 提案中继两端点：POST `/api/memories/{t}/edit-proposal` ←
/// ProposalPatch 序列化（全键在场——Option→null，与 add 的精确匹配先例
/// 一致）、POST `/api/memories/{t}/deprecate-proposal` ← `{"reason":...}`；
/// 非 2xx → Err 消息携带上游状态码与响应体。
#[tokio::test]
async fn rest_backend_propose_forwards_two_endpoints() {
    let server = MockServer::start().await;
    let t = "01TARGETX";
    // edit-proposal：请求体精确匹配（patch 仅 body 有值，其余键 null 在场）
    Mock::given(method("POST"))
        .and(path(format!("/api/memories/{t}/edit-proposal")))
        .and(body_json(serde_json::json!({
            "title": null, "body": "修正后的正文。", "tags": null, "confidence": null
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "01PROPOSEDIT01PROPOSEDIT01", "type": "episodic",
            "scope": "personal:default", "title": "原题", "body": "修正后的正文。",
            "confidence": 0.5, "status": "pending", "tags": [],
            "sources": [format!("lt:edit:{t}")],
            "modified_at": "2026-11-26T00:00:00Z"
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    // 同路径二次请求 → 422（开放提案互斥）→ Err 消息含状态码与响应体
    Mock::given(method("POST"))
        .and(path(format!("/api/memories/{t}/edit-proposal")))
        .respond_with(ResponseTemplate::new(422).set_body_string("proposal conflict"))
        .expect(1)
        .mount(&server)
        .await;
    // deprecate-proposal：`{"reason": ...}` 单键体
    Mock::given(method("POST"))
        .and(path(format!("/api/memories/{t}/deprecate-proposal")))
        .and(body_json(serde_json::json!({ "reason": "已过时" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "01PROPOSEDEP01PROPOSEDEP01", "type": "feedback",
            "scope": "personal:default", "title": "deprecation proposal: 原题",
            "body": "已过时", "confidence": 0.5, "status": "pending", "tags": [],
            "sources": [format!("lt:deprecate:{t}")],
            "modified_at": "2026-11-26T00:00:00Z"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    // edit 中继：提案 Dto 原样回传（pending + lt:edit: 指针）
    let dto = b
        .propose_edit(
            t,
            ProposalPatch {
                body: Some("修正后的正文。".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(dto.status, "pending");
    assert_eq!(dto.sources, vec![format!("lt:edit:{t}")]);

    // 二连击 → 422 → Err 含上游状态码与响应体（不静默吞）
    let err = b
        .propose_edit(
            t,
            ProposalPatch {
                body: Some("第二条修正。".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("422"),
        "错误应携带上游状态码: {err}"
    );
    assert!(
        err.to_string().contains("proposal conflict"),
        "错误应携带上游响应体: {err}"
    );

    // deprecate 中继：提案 Dto 原样回传（pending + lt:deprecate: 指针）
    let dto = b.propose_deprecate(t, "已过时").await.unwrap();
    assert_eq!(dto.status, "pending");
    assert_eq!(dto.type_, "feedback");
    assert_eq!(dto.body, "已过时");
    assert_eq!(dto.sources, vec![format!("lt:deprecate:{t}")]);

    server.verify().await;
}

// ---- M92：list_skills 转发既有列表端点（零新 REST 面）----

fn skill_dto_json(id: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "procedural",
        "scope": "personal:default",
        "title": "发布流程",
        "body": "发布前跑 lingtai memory export 校验",
        "confidence": 0.8,
        "status": "active",
        "tags": [],
        "sources": [],
        "modified_at": "2026-11-29T00:00:00Z",
    })
}

/// 带 scope：GET /api/memories?type=procedural&status=active&scope=…&limit=…
/// ——过滤语义在服务端，本面纯中继（DTO 透传不重判）。
#[tokio::test]
async fn rest_backend_list_skills_forwards_with_scope() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .and(query_param("type", "procedural"))
        .and(query_param("status", "active"))
        .and(query_param("scope", "personal:default"))
        .and(query_param("limit", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            skill_dto_json("01A"),
            skill_dto_json("01B")
        ])))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let got = b
        .list_skills(Some("personal:default"), 2, None)
        .await
        .unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].type_, "procedural");
    assert_eq!(got[0].status, "active");
}

/// 无 scope：URL 不带 scope 段（自由路径全库列表）。
#[tokio::test]
async fn rest_backend_list_skills_forwards_without_scope() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .and(query_param("type", "procedural"))
        .and(query_param("status", "active"))
        .and(query_param("limit", "50"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([skill_dto_json("01C")])),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let got = b.list_skills(None, 50, None).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "01C");
}

// ---- M95：rest 形态 skills 同源锚（Skill 构造面与 wire 等价由 smoke_stdio
// 网关往返补足——本文件是 backend 层测试，无 rmcp wire）----

/// rest 面播种 active procedural（wiremock 中继既有 /api/memories；mock 体
/// = direct 面真库行的 DTO 序列化——serve `to_dto` 产出同型 `MemoryDto`，
/// wire 形状一致）→ `backend.list_skills` 返回经 wire 反序列化的 DTO →
/// `render_skill_md` 产出与 direct 面（同库直取）逐字节一致。渲染单源
/// `render_skill_md` 在此锚定 rest 形态分支：wire 序列化往返不改变渲染输入。
#[tokio::test]
async fn rest_backend_skill_render_matches_direct_face() {
    // direct 面：真 core 播种 active procedural（id 服务端生成——mock 体由
    // 该行 DTO 序列化而来，id/modified_at 天然对齐）
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let direct = DirectBackend::with_defaults(lt.clone());
    lt.add(NewMemory {
        type_: MemoryType::Procedural,
        scope: "personal:default".into(),
        title: Some("发布检查单".into()),
        body: "发布前跑 lingtai memory export 校验".into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec!["release".into()],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    let direct_dtos = direct.list_skills(None, 200, None).await.unwrap();
    assert_eq!(direct_dtos.len(), 1, "direct 面恰一条 active procedural");

    // rest 面：中继既有 /api/memories（过滤语义在服务端，DTO 透传不重判）
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .and(query_param("type", "procedural"))
        .and(query_param("status", "active"))
        .and(query_param("limit", "200"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            serde_json::to_value(&direct_dtos[0]).unwrap()
        ])))
        .expect(1)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let rest_dtos = b.list_skills(None, 200, None).await.unwrap();

    // 同源锚：rest 面 wire 反序列化 DTO 渲染 == direct 面同库行渲染（逐字节）
    assert_eq!(rest_dtos.len(), 1);
    assert_eq!(rest_dtos[0], direct_dtos[0], "wire 往返 DTO 零漂移");
    assert_eq!(
        render_skill_md(&rest_dtos[0]),
        render_skill_md(&direct_dtos[0]),
        "rest 面 skills 渲染与 direct 面逐字节一致"
    );
}

/// （M95-T3）事件游标增量读中继：GET `/api/events`——after 在场带段/
/// None 不带段两形态 + 行镜像解码回组 `Event` 五字段 + 非 2xx Err 携
/// 上游状态码（提案中继同口径）。serve 端 `{events, next}` 契约见
/// lingtai-server webhooks.rs `events_cursor_read` 臂。
#[tokio::test]
async fn rest_backend_list_events_since_relays_cursor_read() {
    let server = MockServer::start().await;
    let row = |id: &str, kind: &str| {
        serde_json::json!({
            "id": id,
            "kind": kind,
            "actor": "dream",
            "payload": { "memory_id": "m1", "pipeline": "encode" },
            "at": "2026-11-30T08:00:00Z",
        })
    };
    // after=Some(&"01A…")：带 after 段 + limit=200（listen 循环批窗）
    Mock::given(method("GET"))
        .and(path("/api/events"))
        .and(query_param("after", "01ANCHORANCHORANCHORANCHORAN"))
        .and(query_param("limit", "200"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "events": [row("01EVENT00000000000000000000", "memories.approved")],
            "next": "01EVENT00000000000000000000",
        })))
        .expect(1)
        .mount(&server)
        .await;
    // after=None：不带 after 段（从头）
    Mock::given(method("GET"))
        .and(path("/api/events"))
        .and(matchers::query_param_is_missing("after"))
        .and(query_param("limit", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "events": [],
            "next": serde_json::Value::Null,
        })))
        .expect(1)
        .mount(&server)
        .await;
    // 5xx → Err（透出状态码，不静默——listen 循环按游标读失败跳过）
    Mock::given(method("GET"))
        .and(path("/api/events"))
        .and(query_param("limit", "2"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    let (evs, scan) = b
        .list_events_since(Some("01ANCHORANCHORANCHORANCHORAN"), 200)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "增量恰 1 条");
    assert_eq!(evs[0].id, "01EVENT00000000000000000000");
    assert_eq!(evs[0].kind, "memories.approved");
    assert_eq!(evs[0].actor, "dream");
    assert_eq!(evs[0].at, "2026-11-30T08:00:00Z");
    assert_eq!(
        evs[0].payload["memory_id"],
        serde_json::json!("m1"),
        "payload 元数据透传"
    );
    // （M95 终审 F-2b）scan 位 = 路由 next 原样透传（本 mock 中 next 与
    // 行 id 同值——中继不加工）
    assert_eq!(scan.as_deref(), Some("01EVENT00000000000000000000"));

    let (evs, scan) = b.list_events_since(None, 1).await.unwrap();
    assert!(evs.is_empty(), "None 从头形态空批照回空集");
    assert!(scan.is_none(), "空批 next=null → scan 位 None");

    let err = b.list_events_since(None, 2).await.unwrap_err();
    assert!(
        err.to_string().contains("500"),
        "错误应携带上游状态码: {err}"
    );
}

/// （M95 终审 F-2b）scan 位根治锁：路由按 kind 过滤后 rows 是幸存行、
/// `next` 才是原始扫描位——两页 mock（页 1 = 3 条非供给相关 kind 行 + next =
/// 页尾 id〔原始扫描位，**不在** rows 内〕；页 2 = 1 条供给相关 kind 行 +
/// next = 该行 id）→ 断言中继返回行集的同时 scan 位越过页 1 全部行
/// （tuple 第二分量 = 页 1 尾 id ≠ 页 1 幸存行批尾——旧「取 rows 批末
/// id」形态在此会钝滞，本测试锁死回归）。
#[tokio::test]
async fn rest_backend_list_events_since_scan_cursor_skips_filtered_region() {
    let server = MockServer::start().await;
    let row = |id: &str, kind: &str| {
        serde_json::json!({
            "id": id,
            "kind": kind,
            "actor": "system",
            "payload": { "memory_id": "m1" },
            "at": "2026-11-30T08:00:00Z",
        })
    };
    // 页 1：after=A → 3 条 memory.feedback（白名单外，路由本应滤出——
    // 本 mock 直接扮演路由过滤后的响应形态）+ next = 原始扫描位（批尾
    // 第 4 条也是 feedback，被滤出不进 rows——scan 位越过 3 条幸存…非
    // 幸存行）
    Mock::given(method("GET"))
        .and(path("/api/events"))
        .and(query_param("after", "01PAGE1ANCHOR0000000000000000"))
        .and(query_param("limit", "200"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "events": [
                row("01FB00000000000000000000000001", "memory.feedback"),
                row("01FB00000000000000000000000002", "memory.feedback"),
                row("01FB00000000000000000000000003", "memory.feedback"),
            ],
            "next": "01RAWTAIL0000000000000000000001",
        })))
        .expect(1)
        .mount(&server)
        .await;
    // 页 2：after=原始扫描位 → 1 条供给相关 kind 行 + next = 该行 id（原始批尾
    // 即本行——供给相关 kind 行不被滤，scan = 行 id）
    Mock::given(method("GET"))
        .and(path("/api/events"))
        .and(query_param("after", "01RAWTAIL0000000000000000000001"))
        .and(query_param("limit", "200"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "events": [row("01APPROVED0000000000000000000001", "memories.approved")],
            "next": "01APPROVED0000000000000000000001",
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    // 页 1：rows = 3 条 feedback；scan 位 = 原始批尾（≠ rows 批末
    // 01FB…03——**越过页 1 全部行**，listen 据此下跳从页 2 起读）
    let (rows, scan) = b
        .list_events_since(Some("01PAGE1ANCHOR0000000000000000"), 200)
        .await
        .unwrap();
    assert_eq!(rows.len(), 3, "页 1 幸存行恰 3 条");
    assert!(
        rows.iter().all(|e| e.kind == "memory.feedback"),
        "页 1 行皆白名单外 kind（mock 扮演过滤后响应）"
    );
    assert_eq!(
        scan.as_deref(),
        Some("01RAWTAIL0000000000000000000001"),
        "scan 位 = 原始扫描位（越过页 1 全部行）：{scan:?}"
    );
    assert_ne!(
        scan.as_deref(),
        rows.last().map(|e| e.id.as_str()),
        "scan 位 ≠ rows 批末（旧形态在此钝滞——根治锁）"
    );
    // 页 2：从原始扫描位续读 → 供给相关 kind 行 + scan = 行 id
    let (rows, scan) = b
        .list_events_since(Some("01RAWTAIL0000000000000000000001"), 200)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "页 2 恰 1 条");
    assert_eq!(rows[0].kind, "memories.approved", "页 2 为供给相关 kind 行");
    assert_eq!(
        scan.as_deref(),
        Some("01APPROVED0000000000000000000001"),
        "页 2 scan 位 = 该行 id（原始批尾即本行）"
    );
}

// ---- M96 T5：memory_add trigger_at 键透传 + reminder_ack 中继（wiremock 契约锁定）----

/// ③ 两形态同 schema（rest 面）：add 请求体精确匹配携带 trigger_at 键
///（skip-None——缺省请求不带键，既有 wire 零漂移；归一在 serve 端，本面
/// 纯透传原始串）；响应 DTO 携归一 trigger_at 读键（与 direct 面同
/// schema——R-M96-T4a）。ack 中继 POST `/api/memories/{id}/ack` → 200
/// `{acked:n}` 逐值回传；404 → Err 携上游状态码与响应体（memory_deprecate
/// 同口径——未知 id 不静默吞为 0）。
#[tokio::test]
async fn rest_backend_add_trigger_at_key_and_ack_relay() {
    let server = MockServer::start().await;
    // add：请求体精确匹配（confidence/expires_at skip-None 不在场；
    // trigger_at 原始串透传——归一在 serve 端）
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .and(body_json(serde_json::json!({
            "type": "semantic",
            "body": "rest 面透传到期键的约定正文",
            "title": null, "scope": null, "tags": [], "sources": [],
            "trigger_at": "2030-06-01T08:00:00+08:00"
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": "01TRIGGERKEY01TRIGGERKEY01",
            "type": "semantic",
            "scope": "personal:default",
            "title": null,
            "body": "rest 面透传到期键的约定正文",
            "confidence": 0.5,
            "status": "pending",
            "tags": [],
            "sources": [],
            "modified_at": "2026-12-02T00:00:00Z",
            "trigger_at": "2030-06-01T00:00:00.000000000Z"
        })))
        .expect(1)
        .mount(&server)
        .await;
    // ack：200 {acked:1}（幂等面 0 值同 schema——两形态 acked 数值直通）
    Mock::given(method("POST"))
        .and(path("/api/memories/01TRIGGERKEY01TRIGGERKEY01/ack"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"acked": 1})))
        .expect(1)
        .mount(&server)
        .await;
    // 幂等重放：200 {acked:0}
    Mock::given(method("POST"))
        .and(path("/api/memories/01IDEMPOTENT01IDEMPOTENT0/ack"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"acked": 0})))
        .expect(1)
        .mount(&server)
        .await;
    // 未知 id：404 → Err 携上游状态码与响应体（不静默吞）
    Mock::given(method("POST"))
        .and(path("/api/memories/01NOPE/ack"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"error": "memory 01NOPE not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    // add：trigger_at 键透传 → 响应 DTO 携归一读键（两形态同 schema）
    let dto = b
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: "rest 面透传到期键的约定正文".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
            confidence: None,
            trigger_at: Some("2030-06-01T08:00:00+08:00".into()),
            expires_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    assert_eq!(
        dto.trigger_at.as_deref(),
        Some("2030-06-01T00:00:00.000000000Z"),
        "读键经 wire 往返呈现（与 direct 面同 schema）"
    );
    assert!(dto.fired_at.is_none(), "写面响应不携带 fired_at");

    // ack 中继：acked 逐值回传（1 与幂等 0 两态）
    assert_eq!(b.ack(&dto.id, None).await.unwrap(), 1, "归零一行");
    assert_eq!(
        b.ack("01IDEMPOTENT01IDEMPOTENT0", None).await.unwrap(),
        0,
        "幂等重放 0 直通"
    );

    // 未知 id → Err 携 404 与响应体（memory_deprecate 同口径）
    let err = b.ack("01NOPE", None).await.unwrap_err();
    assert!(
        err.to_string().contains("404"),
        "错误应携带上游状态码: {err}"
    );
    assert!(
        err.to_string().contains("not found"),
        "错误应携带上游响应体: {err}"
    );

    server.verify().await;
}

/// M96 T7：list_due 中继——GET `/api/due?scope=&window_secs=`（query 精确
/// 匹配；scope None = 不带段，`query_param_is_missing` 锁「无 scope 段」）+
/// 响应 DTO 解码（trigger_at 读键——render_due_catalog 消费面）。
#[tokio::test]
async fn rest_backend_list_due_relay() {
    let server = MockServer::start().await;
    // Some(scope) + 显式 24h 窗口：段与值都入 query
    Mock::given(method("GET"))
        .and(path("/api/due"))
        .and(query_param("scope", "personal:default"))
        .and(query_param("window_secs", "86400"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                "id": "01DUERELAY01DUERELAY01DU",
                "type": "semantic",
                "scope": "personal:default",
                "title": null,
                "body": "十二月五号和小王复盘项目",
                "confidence": 0.6,
                "status": "active",
                "tags": [],
                "sources": [],
                "modified_at": "2026-12-02T00:00:00Z",
                "trigger_at": "2026-12-05T00:00:00.000000000Z",
                "fired_at": "2026-12-02T00:00:00.000000000Z"
            }])),
        )
        .expect(1)
        .mount(&server)
        .await;
    // None scope + 自定义窗口：window_secs=3600 且无 scope 段（自由路径）
    Mock::given(method("GET"))
        .and(path("/api/due"))
        .and(query_param("window_secs", "3600"))
        .and(matchers::query_param_is_missing("scope"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    // Some(scope)：DTO 解码（trigger_at/fired_at 读键往返呈现）
    let got = b.list_due(Some("personal:default"), 86_400).await.unwrap();
    assert_eq!(got.len(), 1, "解码一行");
    assert_eq!(got[0].id, "01DUERELAY01DUERELAY01DU");
    assert_eq!(
        got[0].trigger_at.as_deref(),
        Some("2026-12-05T00:00:00.000000000Z"),
        "trigger_at 读键经 wire 往返（render 消费）"
    );
    assert!(got[0].fired_at.is_some(), "fired_at 读键在场");

    // None scope：自由路径（无 scope 段）→ 空目录
    let got = b.list_due(None, 3_600).await.unwrap();
    assert!(got.is_empty(), "空目录直通");

    server.verify().await;
}

// ---- 批 11（spec §5.2 附加件②）：双形态覆盖测试——rest 形态全矩阵 ----

/// 工具全矩阵 × rest 形态（spec §5.2「遍历工具 × {Direct,Rest} 断言
/// 无『未实现』bail」的 rest 半边；direct 半边 = tests/direct.rs
/// `tools_coverage_direct`）。基础设施沿本文件 wiremock 中继形态：
/// rest 形态是全端点真实现（各工具中继既定 `/api` 端点），最强断言
/// ——tools/list 注册面全部工具零缺 + 逐工具**最小入参**真调用全部成功
/// （每个端点 mock `.expect` 精确计数 + `server.verify` 锁「真实现了
/// 而非缺」）。新增工具时矩阵与 mocks 两处同步扩展（docs/api.md §3.2
/// 检查单第 2 步）。
#[tokio::test]
async fn tools_coverage_rest() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    // memory_search → GET /api/search?q=&limit=20（trait 契约固定 20）
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "qt"))
        .and(query_param("limit", "20"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"hits": [dto_json("01covhit")] })),
        )
        .expect(1)
        .mount(&server)
        .await;
    // memory_get + source_view 共用 GET /api/memories/{id}（目标行 get 2 次）
    Mock::given(method("GET"))
        .and(path("/api/memories/01covmem"))
        .respond_with(ResponseTemplate::new(200).set_body_json(mem_json(
            "01covmem",
            "personal:default",
            &[],
        )))
        .expect(2)
        .mount(&server)
        .await;
    // memory_add → POST /api/memories（请求体 wire 键形状由
    // rest_backend_search_and_add 精确锁定，本矩阵只锁端点可达）
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .respond_with(ResponseTemplate::new(201).set_body_json(dto_json("01covadd")))
        .expect(1)
        .mount(&server)
        .await;
    // memory_edit → POST /api/memories/{id}/edit-proposal
    Mock::given(method("POST"))
        .and(path("/api/memories/01covmem/edit-proposal"))
        .respond_with(ResponseTemplate::new(200).set_body_json(dto_json("01covedit")))
        .expect(1)
        .mount(&server)
        .await;
    // memory_deprecate → POST /api/memories/{id}/deprecate-proposal
    Mock::given(method("POST"))
        .and(path("/api/memories/01covdep/deprecate-proposal"))
        .respond_with(ResponseTemplate::new(200).set_body_json(dto_json("01covdone")))
        .expect(1)
        .mount(&server)
        .await;
    // reminder_ack → POST /api/memories/{id}/ack
    Mock::given(method("POST"))
        .and(path("/api/memories/01covmem/ack"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"acked": 1})))
        .expect(1)
        .mount(&server)
        .await;
    // handoff_list → GET /api/handoffs?direction=in&status=pending,accepted
    Mock::given(method("GET"))
        .and(path("/api/handoffs"))
        .and(query_param("direction", "in"))
        .and(query_param("status", "pending,accepted"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .expect(1)
        .mount(&server)
        .await;
    // handoff_get → GET /api/handoffs/{id}
    Mock::given(method("GET"))
        .and(path("/api/handoffs/01covhnd"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "01covhnd", "from_user": "alice", "from_machine": null, "from_agent": null,
            "to_user": "default", "to_machine": null, "to_agent": null,
            "note": {"state": "现状。", "decisions": "决策。", "next_steps": "下一步。", "pitfalls": "坑。"},
            "session_refs": [], "parent_handoff_id": null, "status": "pending",
            "created_at": "2026-12-12T00:00:00Z", "accepted_at": null, "closed_at": null,
            "docs": [], "memory_snapshots": [], "declined": null,
        })))
        .expect(1)
        .mount(&server)
        .await;
    // handoff_accept → POST /api/handoffs/{id}/accept
    Mock::given(method("POST"))
        .and(path("/api/handoffs/01covhnd/accept"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "01covhnd", "status": "accepted"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let backend = Arc::new(RestBackend {
        base: reqwest::Url::parse(&server.uri())?,
        auth_token: None,

        timeout: None,
    });
    let ms = MemServer::new(backend, "personal:default");
    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        ms.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;

    // 注册面：tools/list 全量（10 名 ASCII 升序硬锁——与 direct 形态同款
    // 断言，矩阵两半边同构）
    let tools = client.list_tools(Default::default()).await?;
    let mut names: Vec<String> = tools.tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(tools.tools.len(), 10, "十件套总数锁死：{names:?}");
    assert_eq!(
        names,
        vec![
            "handoff_accept",
            "handoff_get",
            "handoff_list",
            "memory_add",
            "memory_deprecate",
            "memory_edit",
            "memory_get",
            "memory_search",
            "reminder_ack",
            "source_view"
        ]
    );

    // 分发面：逐工具最小入参真调用（每工具一次真实中继——mock 计数 +
    // verify 锁每个端点真实现了而非「缺」）。工具清单与注册面同基数
    // （新工具两处同步扩）。
    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("handoff_list", serde_json::json!({})),
        ("handoff_get", serde_json::json!({"id": "01covhnd"})),
        ("handoff_accept", serde_json::json!({"id": "01covhnd"})),
        ("memory_search", serde_json::json!({"query": "qt"})),
        ("memory_get", serde_json::json!({"id": "01covmem"})),
        (
            "memory_add",
            serde_json::json!({"type": "episodic", "body": "rest 覆盖矩阵新增正文档言。"}),
        ),
        (
            "memory_edit",
            serde_json::json!({"id": "01covmem", "body": "rest 覆盖矩阵提案正文档言。"}),
        ),
        (
            "memory_deprecate",
            serde_json::json!({"id": "01covdep", "reason": "rest 覆盖矩阵废弃理由"}),
        ),
        ("source_view", serde_json::json!({"id": "01covmem"})),
        ("reminder_ack", serde_json::json!({"id": "01covmem"})),
    ];
    assert_eq!(cases.len(), 10, "矩阵与注册面同基数：{cases:?}");
    for (tool, args_v) in &cases {
        let got = client
            .call_tool(
                CallToolRequestParams::new(*tool)
                    .with_arguments(args_v.as_object().unwrap().clone()),
            )
            .await;
        let got = match got {
            Ok(g) => g,
            Err(e) => {
                panic!("{tool} rest 形态须真实可调用（『未实现』bail / 协议错即矩阵缺口）: {e}")
            }
        };
        assert_ne!(
            got.is_error,
            Some(true),
            "{tool} rest 形态不得回工具错误（『未实现』bail 形态）"
        );
    }

    client.cancel().await?;
    server_handle.await??;
    // 每个端点恰命中预期次数——「全端点真实现」的 verify 半边
    server.verify().await;
    Ok(())
}

/// M99（R4-B1）：search_as 的 since/until raw 串透传——append 到
/// `/api/search` query（serve 端校验/归一，本面纯转发）；均 None
/// 时两键缺席（零漂移锚——既有请求 URL 不变）。
#[tokio::test]
async fn rest_backend_search_as_since_until_passthrough() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "x"))
        .and(query_param("limit", "20"))
        .and(query_param("since", "2026-01-01T00:00:00Z"))
        .and(query_param("until", "2026-02-01T00:00:00Z"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": [dto_json("01ARZ3NDEKTSV4RRFFQ69G5FAV")]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // None 形态：两键缺席（query_param 不匹配 absent——单独 mock 承接）
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .and(query_param("q", "x"))
        .and(query_param("limit", "20"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": []
        })))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,

        timeout: None,
    };
    // 双键透传（mock 精确匹配两 query_param——缺一即 404 由 wiremock 兜）
    let out = b
        .search_as(
            "x",
            None,
            None,
            None,
            Some("2026-01-01T00:00:00Z"),
            Some("2026-02-01T00:00:00Z"),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.hits.len(), 1);
    // None 形态两键缺席
    let out = b
        .search_as("x", None, None, None, None, None, None, None)
        .await
        .unwrap();
    assert!(out.hits.is_empty());
}

/// 网关形态（`lingtai local` = MemServer + RestBackend）的保留指针拒绝：
/// 判定在工具层——`sources` 带 `lt:` 打头的保留指针时不出上游（`POST /api/memories`
/// 零命中），答 INVALID_PARAMS 且文案点名条目；普通 source 照常出上游。
/// 判定若只在领域咽口，网关会把上游 400 包成 internal_error。
#[tokio::test]
async fn rest_memory_add_rejects_reserved_pointer_in_tool_layer() -> anyhow::Result<()> {
    use lingtai_types::model::{
        DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, is_reserved_pointer,
        reserved_pointer_msg,
    };
    let server = MockServer::start().await;
    let edit = format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let deprecate = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let cases: Vec<Vec<String>> = vec![
        vec![edit.clone()],
        vec![deprecate.clone()],
        vec![format!(
            "{EDIT_PROPOSAL_POINTER_PREFIX}{DEPRECATE_PROPOSAL_POINTER_PREFIX}x"
        )],
        vec!["file:a.md".to_string(), "lt:deprecate:x".to_string()],
        vec!["lt:t:mac-1:s-1:0123456789abcdef".to_string()],
        vec!["lt:".to_string()],
    ];
    // 带保留指针的请求一次都不该出上游（命中即 verify 红）
    for sources in &cases {
        Mock::given(method("POST"))
            .and(path("/api/memories"))
            .and(matchers::body_partial_json(
                serde_json::json!({ "sources": sources }),
            ))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": "upstream must not be reached"
            })))
            .expect(0)
            .mount(&server)
            .await;
    }
    // 正向对照：普通 source 照常出上游（应答带上游回的 sources）
    let mut plain = dto_json("01JD6WQ0MV7Z2XK5N8YTF3ABCD");
    plain["sources"] = serde_json::json!(["file:a.md"]);
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .and(matchers::body_partial_json(serde_json::json!({
            "sources": ["file:a.md"]
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(plain))
        .expect(1)
        .mount(&server)
        .await;

    let backend = Arc::new(RestBackend {
        base: reqwest::Url::parse(&server.uri())?,
        auth_token: None,

        timeout: None,
    });
    let ms = MemServer::new(backend, "personal:default");
    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        ms.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;
    let call = |sources: serde_json::Value| {
        CallToolRequestParams::new("memory_add").with_arguments(
            serde_json::json!({
                "type": "episodic",
                "body": "网关形态的写入正文",
                "sources": sources,
            })
            .as_object()
            .unwrap()
            .clone(),
        )
    };
    for sources in &cases {
        let named = sources
            .iter()
            .find(|s| is_reserved_pointer(s))
            .expect("每条用例都带保留指针");
        let err = match client.call_tool(call(serde_json::json!(sources))).await {
            Err(rmcp::ServiceError::McpError(e)) => e,
            Err(other) => panic!("{sources:?} 须是工具错，实际：{other}"),
            Ok(_) => panic!("{sources:?} 须被拒绝"),
        };
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::INVALID_PARAMS,
            "{sources:?} 须 invalid_params：{err}"
        );
        assert!(
            err.message.contains(&reserved_pointer_msg(named)),
            "{sources:?} 文案点名条目：{}",
            err.message
        );
    }

    let got = client
        .call_tool(call(serde_json::json!(["file:a.md"])))
        .await?;
    let v = got.structured_content.expect("memory_add 结构化输出");
    assert_eq!(
        v["sources"],
        serde_json::json!(["file:a.md"]),
        "普通 source 照常出上游，应答原样带回：{v}"
    );

    client.cancel().await?;
    server_handle.await??;
    // 拒绝的每条零命中、正向对照恰一次
    server.verify().await;
    Ok(())
}

/// 网关形态的提案互斥出路：上游（serve）对占着互斥位的已应用提案行答 409、正文带
/// `existing_proposal_applied: true` 与出路句时，网关对非 2xx「带出上游状态与整个正文」把整句
/// 原样送到 agent 手里（agent 走的就是这条路、没有 REST 入口——出路句在服务层拼，网关不解释
/// 正文，这里钉的是透传）；`memory_edit` / `memory_deprecate` 两段同款。
#[tokio::test]
async fn rest_proposals_carry_the_upstream_way_out_in_the_tool_error() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    let (target, pid) = ("01AAAAAAAAAAAAAAAAAAAAAAAA", "01BBBBBBBBBBBBBBBBBBBBBBBB");
    let way_out = format!(
        "an open proposal already exists for memory {target}: proposal {pid} was already applied — \
         archive it in the review queue before proposing again"
    );
    let conflict = serde_json::json!({
        "error": format!("invalid: {way_out}"),
        "existing_proposal_id": pid,
        "existing_proposal_applied": true,
    });
    // memory_edit → POST /api/memories/{target}/edit-proposal（上游 409）
    Mock::given(method("POST"))
        .and(path(format!("/api/memories/{target}/edit-proposal")))
        .respond_with(ResponseTemplate::new(409).set_body_json(conflict.clone()))
        .expect(1)
        .mount(&server)
        .await;
    // memory_deprecate → POST /api/memories/{target}/deprecate-proposal（上游 409 同款）
    Mock::given(method("POST"))
        .and(path(format!("/api/memories/{target}/deprecate-proposal")))
        .respond_with(ResponseTemplate::new(409).set_body_json(conflict))
        .expect(1)
        .mount(&server)
        .await;

    let backend = Arc::new(RestBackend {
        base: reqwest::Url::parse(&server.uri())?,
        auth_token: None,
        timeout: None,
    });
    let ms = MemServer::new(backend, "personal:default");
    let (server_transport, client_transport) = tokio::io::duplex(4096);
    let server_handle = tokio::spawn(async move {
        ms.serve(server_transport).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_transport).await?;
    for (tool, args) in [
        (
            "memory_edit",
            serde_json::json!({ "id": target, "body": "网关形态的提案修改正文。" }),
        ),
        (
            "memory_deprecate",
            serde_json::json!({ "id": target, "reason": "网关形态的下线理由。" }),
        ),
    ] {
        let err = match client
            .call_tool(
                CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
            )
            .await
        {
            Err(rmcp::ServiceError::McpError(e)) => e,
            Err(other) => panic!("{tool} 须是工具错，实际：{other}"),
            Ok(_) => panic!("{tool} 上游 409 须报工具错"),
        };
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::INTERNAL_ERROR,
            "{tool} 网关形态把上游非 2xx 包成 internal_error：{err}"
        );
        let msg = &err.message;
        assert!(
            msg.contains("409") && msg.contains(&format!("proposal {pid} was already applied")),
            "{tool} 消息带上游状态与出路句：{msg}"
        );
        assert!(
            msg.contains("archive it in the review queue before proposing again")
                && msg.contains("existing_proposal_applied"),
            "{tool} 整个 409 正文都在消息里（additive 键在内）：{msg}"
        );
    }

    client.cancel().await?;
    server_handle.await??;
    server.verify().await;
    Ok(())
}
