//! lingtai-server 集成测试（TDD Step 1，先于实现）：oneshot 驱动真实 router，
//! 断言 REST/UI/MCP 挂载/备份循环的真实行为；tempdir 作 data_dir。

mod common;

use common::{DataDir, SharedBuf, authed_test_app, create_user_via_api, tool_payload};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_llm::EmbedCfg;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_search::engine::SearchTuning;
use lingtai_search::index::MemFilter;
use lingtai_search::vector::Embedder;
use lingtai_server::backup::backup_loop;
use lingtai_server::{AppState, DreamCfg, ServeConfig, build_router, run};
use lingtai_store::backend::Role;
use lingtai_types::model::{MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript};
use tower::ServiceExt;
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn test_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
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

async fn body_string(body: Body) -> String {
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn get(app: &axum::Router, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn post_json(app: &axum::Router, uri: &str, body: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 任意 method 的 JSON 请求（PATCH/POST 复用），可带 x-lingtai-actor 头。
async fn req_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: &str,
    actor: Option<&str>,
) -> axum::http::Response<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(a) = actor {
        b = b.header("x-lingtai-actor", a);
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    serde_json::from_str(&body_string(resp.into_body()).await).unwrap()
}

/// 只读直查底账库行数，断言 capture 落表（同 lingtai-mcp 测试的模式）。
fn count(data_dir: &Path, table: &str) -> i64 {
    let conn = rusqlite::Connection::open_with_flags(
        data_dir.join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[tokio::test]
async fn api_roundtrip() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 新增：默认 scope 取后端默认（测试态为 personal:hjx），status=pending
    // （wire 键统一 `type`——M2 起 POST body 不再接受 `type_`）
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"feedback","body":"回答一律用中文"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let dto: serde_json::Value =
        serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert_eq!(dto["status"], "pending");
    assert_eq!(dto["scope"], "personal:hjx");
    assert_eq!(dto["type"], "feedback");
    assert!(dto.get("type_").is_none(), "响应 wire 键不得残留 type_");
    let id = dto["id"].as_str().unwrap().to_string();
    // R-B15-1：pending 默认不可检索——行级 owner 批转后再断言检索面
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active","reason":"seed"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "roundtrip 种子批转");

    // 中文检索：hits[0].body 命中
    let resp = get(&app, "/api/search?q=%E5%9B%9E%E7%AD%94").await; // q=回答
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert_eq!(v["hits"].as_array().unwrap().len(), 1);
    assert!(v["hits"][0]["body"].as_str().unwrap().contains("中文"));
    assert_eq!(v["hits"][0]["id"].as_str().unwrap(), id);
    assert_eq!(v["hits"][0]["type"], "feedback");

    // 查询参数 type 过滤（wire 名 `type`）：命中 feedback、滤空 episodic
    let resp = get(&app, "/api/search?q=%E5%9B%9E%E7%AD%94&type=feedback").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert_eq!(v["hits"].as_array().unwrap().len(), 1);
    let resp = get(&app, "/api/search?q=%E5%9B%9E%E7%AD%94&type=episodic").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert_eq!(v["hits"].as_array().unwrap().len(), 0);
    // 未知 type 取值 → 400（调用方输入问题）
    let resp = get(&app, "/api/search?q=%E5%9B%9E%E7%AD%94&type=bogus").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // limit 钳制：limit=0 → 1 条
    let resp = get(&app, "/api/search?q=%E5%9B%9E%E7%AD%94&limit=0").await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert_eq!(v["hits"].as_array().unwrap().len(), 1);

    // 查询语法错误（q 为孤立的 `"`）是调用方输入问题 → 400，不是 500
    let resp = get(&app, "/api/search?q=%22").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert!(v["error"].is_string(), "400 body 应为 {{error}}: {v}");
    // 裸 AND 同属语法错误 → 400
    let resp = get(&app, "/api/search?q=AND").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 按 id 读取 / 未命中 404
    let resp = get(&app, &format!("/api/memories/{id}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let got: serde_json::Value =
        serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert_eq!(got["body"].as_str().unwrap(), "回答一律用中文");
    let resp = get(&app, "/api/memories/01AAAAAAAAAAAAAAAAAAAAAAAA").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 校验失败 → 400（未知 type；wire 键为 `type`）
    let resp = post_json(&app, "/api/memories", r#"{"type":"bogus","body":"正文"}"#).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    // JSON 反序列化失败 → 4xx
    let resp = post_json(&app, "/api/memories", "{ not json").await;
    assert!(resp.status().is_client_error());
}

/// scope 含逗号拒写：400 + 专名文案（查询面 `scope=` 按逗号切分，
/// 带逗号的行无法被单值过滤命中）。
#[tokio::test]
async fn memory_scope_with_comma_rejected() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"feedback","body":"回答一律用中文","scope":"team:eng,ops"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    assert!(
        v["error"]
            .as_str()
            .is_some_and(|s| s.contains("scope must not contain ','")),
        "400 文案须点明逗号：{v}"
    );
}

#[tokio::test]
async fn capture_transcript_lands_in_table() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let (t0, e0) = (
        count(dir.path(), "transcripts"),
        count(dir.path(), "events"),
    );
    let resp = post_json(
        &app,
        "/api/capture",
        r#"{"kind":"transcript","payload":{"machine":"mac-1","project":"lingtai",
            "session_id":"s-1","agent":"claude","content":"用户要求先写测试再实现"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // 落 transcripts 而非 events
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);
    assert_eq!(count(dir.path(), "events"), e0);

    // 非 transcript kind → events 表
    let resp = post_json(
        &app,
        "/api/capture",
        r#"{"kind":"hook","payload":{"tool":"x"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(count(dir.path(), "events"), e0 + 1);

    // transcript payload 缺字段 → 400 且不落库
    let resp = post_json(
        &app,
        "/api/capture",
        r#"{"kind":"transcript","payload":{"machine":"m"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);
}

/// 采集面保留服务端自有的事件域：种类目录里的每个 kind、每个裸域名、以及
/// 目录里还没有的同域 kind 都被拒（400、正文点名域与 kind、零写入）；
/// writer 自有的 kind（带点、大小写与前导空白不折叠的形似值）照旧落库。
#[tokio::test]
async fn capture_rejects_server_owned_event_domains() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 目录与域表经端点取（集成测试够不着 serve 的 pub(crate) 常量）
    let catalog = json_body(get(&app, "/api/events/kinds").await).await;
    let listed = |key: &str, field: &str| -> Vec<String> {
        catalog[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v[field].as_str().unwrap().to_string())
            .collect()
    };
    let kinds = listed("kinds", "kind");
    let domains = listed("domains", "id");
    assert!(kinds.iter().any(|k| k == "memories.rolled_back"));
    assert!(domains.iter().any(|d| d == "ingest"));

    let e0 = count(dir.path(), "events");
    let mut reserved = kinds.clone();
    reserved.extend(domains.iter().cloned());
    // 目录里还没有的同域 kind 同样保留——按域判，不按 kind 清单
    let uncataloged = "memories.probe_not_in_catalog";
    assert!(!kinds.iter().any(|k| k == uncataloged));
    reserved.push(uncataloged.to_string());
    for kind in &reserved {
        let body = format!(r#"{{"kind":"{kind}","payload":{{"n":1}}}}"#);
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "kind {kind:?} 应被拒"
        );
        let text = body_string(resp.into_body()).await;
        let domain = kind.split('.').next().unwrap();
        assert!(
            text.contains(&format!("reserved event domain ({domain})")) && text.contains(kind),
            "kind {kind:?} 的正文应点名域与 kind，得 {text:?}"
        );
    }
    // 回显截断：超过 64 个字符的保留域 kind，错误正文不跟着放大（kind 来自
    // 请求体）；仍按保留域拒——形态约束（≤128 字符）它还够得上
    let long = format!("memories.{}", "x".repeat(100));
    let body = format!(r#"{{"kind":"{long}","payload":{{}}}}"#);
    let resp = post_json(&app, "/api/capture", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "超长 kind 应被拒");
    let text = body_string(resp.into_body()).await;
    assert!(
        text.contains("reserved event domain (memories)") && text.chars().count() < 160,
        "超长 kind 的错误正文应截断回显，得 {} 个字符",
        text.chars().count()
    );
    // 形态约束排在保留域判定之前：超过 128 个字符的 kind 先按形态拒，回显同样截断
    let huge = format!("memories.{}", "x".repeat(300));
    let body = format!(r#"{{"kind":"{huge}","payload":{{}}}}"#);
    let resp = post_json(&app, "/api/capture", &body).await;
    let text = body_string(resp.into_body()).await;
    assert!(
        text.contains("invalid kind (longer than 128 characters)") && text.chars().count() < 160,
        "{text:?}"
    );
    assert_eq!(count(dir.path(), "events"), e0, "保留域的 kind 零写入");

    // writer 自有的 kind 照旧落库：带点 / 大小写不折叠的形似值；前导空白
    // 的形似值另按 kind 形态约束拒（见 capture_rejects_malformed_kinds）
    for kind in ["tool.done", "Memories.rolled_back"] {
        let body = format!(r#"{{"kind":"{kind}","payload":{{"n":1}}}}"#);
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::NO_CONTENT,
            "kind {kind:?} 应落库"
        );
    }
    assert_eq!(count(dir.path(), "events"), e0 + 2);
}

/// 采集面的 kind 形态约束（与订阅面条目共用一个校验器）：空串、含空白 /
/// 控制字符、超长 → 400 零写入，正文点名原因、回显截到 64 个字符；原样
/// 判、不 trim（`" hook.call"` 也拒——带空白的 kind 订阅面写不出来，等于采集
/// 了也没人能订）；合法的照旧 2xx。
#[tokio::test]
async fn capture_rejects_malformed_kinds() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let e0 = count(dir.path(), "events");

    let long = "a.".to_string() + &"x".repeat(127);
    assert_eq!(long.chars().count(), 129, "夹具自检");
    let exactly_128 = "a.".to_string() + &"x".repeat(126);
    for (kind, why) in [
        (" hook.call".to_string(), "前导空白"),
        ("hook call".to_string(), "中间空白"),
        ("hook\tcall".to_string(), "控制字符"),
        ("".to_string(), "空串"),
        (long.clone(), "超长"),
    ] {
        let body = format!(
            r#"{{"kind":{},"payload":{{"n":1}}}}"#,
            serde_json::json!(kind)
        );
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "{why} {kind:?} 应被拒"
        );
        let text = body_string(resp.into_body()).await;
        assert!(text.contains("invalid kind ("), "{why}：{text:?}");
        assert!(
            text.chars().count() < 160,
            "错误正文不跟着 kind 放大：{text:?}"
        );
    }
    // 文案点名原因
    for (kind, problem) in [
        (" hook.call", "contains whitespace or control characters"),
        ("", "must not be empty"),
        ("hook call", "contains whitespace or control characters"),
    ] {
        let body = format!(
            r#"{{"kind":{},"payload":{{"n":1}}}}"#,
            serde_json::json!(kind)
        );
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{kind:?}");
        let text = body_string(resp.into_body()).await;
        assert!(
            text.contains(&format!("invalid kind ({problem})")),
            "{kind:?} 的正文应点名 {problem:?}：{text:?}"
        );
    }
    let body = format!(
        r#"{{"kind":{},"payload":{{"n":1}}}}"#,
        serde_json::json!(long)
    );
    let resp = post_json(&app, "/api/capture", &body).await;
    let text = body_string(resp.into_body()).await;
    assert!(
        text.contains("invalid kind (longer than 128 characters)"),
        "{text:?}"
    );
    assert_eq!(count(dir.path(), "events"), e0, "不合形态的 kind 零写入");

    // 合法的照旧：恰 128 个字符、带点的 writer 自有 kind；transcript 走它自己的
    // 载荷校验（这里给全字段 → 204）
    for kind in [&exactly_128, "hook.call", "a.**"] {
        let body = format!(
            r#"{{"kind":{},"payload":{{"n":1}}}}"#,
            serde_json::json!(kind)
        );
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(resp.status(), StatusCode::NO_CONTENT, "{kind:?} 应落库");
    }
    assert_eq!(count(dir.path(), "events"), e0 + 3);
    let resp = post_json(
        &app,
        "/api/capture",
        r#"{"kind":"transcript","payload":{"machine":"mac-1","project":"lingtai",
            "session_id":"s-k","agent":"claude","content":"用户要求先写测试再实现"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn capture_transcript_upserts_per_session() {
    // M2-2：同 (machine, session_id) 重传全量 → 服务端 upsert，只留最新一行
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let body = |session_id: &str, content: &str| {
        format!(
            r#"{{"kind":"transcript","payload":{{"machine":"mac-1","project":"lingtai",
                "session_id":"{session_id}","agent":"claude","content":"{content}"}}}}"#
        )
    };
    for c in ["第一次全量", "第二次全量"] {
        let resp = post_json(&app, "/api/capture", &body("s-1", c)).await;
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }
    assert_eq!(
        count(dir.path(), "transcripts"),
        1,
        "同会话重传不得产生第二行"
    );

    // 存活行内容为第二次（且换不同 session 会另起一行）
    let conn = rusqlite::Connection::open_with_flags(
        dir.path().join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let content: String = conn
        .query_row("SELECT content FROM transcripts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(content, "第二次全量");

    let resp = post_json(&app, "/api/capture", &body("s-2", "另一会话")).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(count(dir.path(), "transcripts"), 2);
}

/// session-end hook 上送原始 JSONL 整文件（不切段）：`/api/capture` 须接得住
/// 超过 axum 缺省 2MB 的请求体，否则长会话恒 413、hook 侧落 outbox 永远
/// 重放失败；放宽只限本路由——其余 JSON 端点超限仍 413。
#[tokio::test]
async fn capture_accepts_transcript_larger_than_default_body_limit() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let over_default = 3 * 1024 * 1024;
    let body = format!(
        r#"{{"kind":"transcript","payload":{{"machine":"mac-1","project":"lingtai",
            "session_id":"s-big","agent":"claude-code","content":"{}"}}}}"#,
        "x".repeat(over_default)
    );
    let resp = post_json(&app, "/api/capture", &body).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(count(dir.path(), "transcripts"), 1);

    let resp = post_json(
        &app,
        "/api/memories",
        &format!(
            r#"{{"scope":"personal:default","body":"{}"}}"#,
            "y".repeat(over_default)
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

/// （M14，spec §12.10-2，Task B）REST `/api/capture` 的 Rewrite 软失效联动：
/// 重捕获非前缀内容 → 旧 source 记忆（新格式前缀 `lt:t:<machine>:<session>:`
/// 命中）置 conflict + `memories.invalidated` 审计事件；首次归档与 Growth
/// 不联动；响应形状冻结 204 无体（accept-m2/m5/m7 断言锁定）。
#[tokio::test]
async fn capture_rewrite_soft_invalidates_session_memories() {
    let dir = DataDir::new();
    let state = test_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    // 新格式内容寻址 source 的 active 记忆（dream encode 产物形状）
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("旧分支记忆".into()),
            body: "回退前的会话决策记忆。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac-1:s-rw:{}", "ab".repeat(8))],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();

    let body = |content: &str| {
        format!(
            r#"{{"kind":"transcript","payload":{{"machine":"mac-1","project":"lingtai",
                "session_id":"s-rw","agent":"claude","content":"{content}"}}}}"#
        )
    };
    // 首次归档 + Growth（续写）：响应 204 照旧，不联动
    for c in ["分支甲的会话流水", "分支甲的会话流水+续写"] {
        let resp = post_json(&app, "/api/capture", &body(c)).await;
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "首次归档与 Growth 不联动"
    );

    // Rewrite（回退/分叉，非前缀）：204 无体不变 + 旧 source 记忆软失效
    let resp = post_json(&app, "/api/capture", &body("回退后的另一分支流水")).await;
    assert_eq!(
        resp.status(),
        StatusCode::NO_CONTENT,
        "capture 响应形状冻结（204 无体，不增键）"
    );
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(
        got.status,
        MemoryStatus::Conflict,
        "Rewrite 后旧 source 记忆置 conflict"
    );
    assert_eq!(got.body, m.body, "正文不动（仅状态位，不删除）");

    // 审计事件一条：kind=memories.invalidated、actor=capture、payload 列 id
    let payloads = lt
        .store
        .latest_event_payloads(&["memories.invalidated".to_string()])
        .await
        .unwrap();
    let payload = payloads
        .iter()
        .find(|(kind, _)| kind == "memories.invalidated")
        .and_then(|(_, p)| p.as_ref())
        .expect("联动落 memories.invalidated 审计事件");
    assert!(
        payload
            .get("memory_ids")
            .unwrap()
            .to_string()
            .contains(&m.id),
        "事件 payload 列出失效 memory_id：{payload}"
    );
    assert_eq!(payload["session"], "s-rw", "事件 payload 带会话标识");
}

// ---- M18（spec §12.14，Task 2）：capture 链 owner 身份注入（双用户隔离） ----
// 带鉴权 router 夹具自 M22（spec §12.18 R-M22-5）公共化：
// tests/common/mod.rs `authed_test_app`（tests/users.rs 同源消费）。

/// Bearer token + JSON body 的 POST（authed 夹具专用；post_json 无鉴权头）。
async fn bearer_json(
    app: &axum::Router,
    token: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// Bearer token 的 GET（authed 夹具面；无鉴权 GET 走 [`get`]）。
async fn bearer_get(app: &axum::Router, token: &str, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 双用户 capture 隔离（M18 核心用例）：alice/bob 各持 token 对同一
/// (machine, session_id) capture → transcripts 两行共存（owner 各归各，
/// upsert 键含 owner——互不替换互不可合并）；alice 的 Rewrite 只软失效
/// 本人库记忆，bob 的记忆不受扰。payload 携带的外来 owner 字段被服务端
/// 忽略（R-M18-1）；bootstrap 超管（单 token 形态，身份恒 "default"）的
/// capture 落 default 租户（R-M18-2 零漂移口径）。
#[tokio::test]
async fn capture_isolated_by_user_token() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), "tok-m18-bootstrap");
    let alice = create_user_via_api(&app, "tok-m18-bootstrap", "alice", false).await;
    let bob = create_user_via_api(&app, "tok-m18-bootstrap", "bob", false).await;

    let cap = |session_id: &str, content: &str| {
        format!(
            r#"{{"kind":"transcript","payload":{{"machine":"mac-iso","project":"lingtai",
                "session_id":"{session_id}","agent":"claude","content":"{content}"}}}}"#
        )
    };
    // alice 先对 (mac-iso, s-iso) 传 content A → 204
    let resp = bearer_json(
        &app,
        &alice,
        "/api/capture",
        &cap("s-iso", "alice 分支甲的会话流水"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    // bob 同 (machine, session) 传 content B，payload 夹带外来 owner 字段
    // （R-M18-1：服务端忽略——owner 只取 token 解析）→ 204
    let foreign = r#"{"kind":"transcript","payload":{"machine":"mac-iso","project":"lingtai",
        "session_id":"s-iso","agent":"claude","content":"bob 分支乙的会话流水","owner":"mallory"}}"#;
    let resp = bearer_json(&app, &bob, "/api/capture", foreign).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // 库内两行共存：owner = 呈递 token 解析出的用户；外来 owner 不落行
    assert_eq!(
        count(dir.path(), "transcripts"),
        2,
        "同 (machine,session) 双 owner 应两行共存（互不替换）"
    );
    let conn = rusqlite::Connection::open_with_flags(
        dir.path().join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut stmt = conn
        .prepare("SELECT owner, content FROM transcripts ORDER BY owner")
        .unwrap();
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![
            ("alice".to_string(), "alice 分支甲的会话流水".to_string()),
            ("bob".to_string(), "bob 分支乙的会话流水".to_string()),
        ],
        "owner = 呈递 token 的用户；payload 外来 owner 被忽略"
    );

    // 两人的会话派生记忆（dream encode 产物形状；归属按 R-M18-5 的
    // scope `personal:<owner>` 口径）
    let mem_of = |user: &str, title: &str, tail: &str| NewMemory {
        type_: MemoryType::Episodic,
        scope: format!("personal:{user}"),
        title: Some(title.into()),
        body: "回退前的会话决策记忆。".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:t:mac-iso:s-iso:{tail}")],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let ma = lt
        .add(mem_of("alice", "alice 旧分支记忆", &"a".repeat(16)))
        .await
        .unwrap();
    let mb = lt
        .add(mem_of("bob", "bob 分支乙记忆", &"b".repeat(16)))
        .await
        .unwrap();
    // M32: 项目打标（spec §A1-2，终审 Important-1）——alice 的三段子 scope
    // 产物（personal:<owner>:<project>，encode 产侧打标起大量产出）：同属
    // 本人库树，Rewrite 软失效不得漏（精确等值过滤会令 M14 安全网对新
    // 产线失联）
    let m_sub = lt
        .add(NewMemory {
            type_: MemoryType::User,
            scope: "personal:alice:lingtai".into(),
            title: Some("alice 项目子库旧分支记忆".into()),
            body: "回退前的项目级偏好记忆。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac-iso:s-iso:{}", "c".repeat(16))],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();

    // alice Rewrite（非前缀回退）：响应形状冻结 204 无体；只软失效本人库
    let resp = bearer_json(
        &app,
        &alice,
        "/api/capture",
        &cap("s-iso", "alice 回退后的另一分支流水"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::NO_CONTENT,
        "capture 响应形状冻结（204 无体，不增键）"
    );
    assert_eq!(
        lt.store.get_memory(&ma.id).await.unwrap().unwrap().status,
        MemoryStatus::Conflict,
        "alice 的 Rewrite 软失效本人库记忆"
    );
    // M32: 项目打标（spec §A1-2，终审 Important-1）——三段子 scope 产物
    // 在本人 Rewrite 后同样被软失效置 conflict
    assert_eq!(
        lt.store
            .get_memory(&m_sub.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Conflict,
        "alice 的 Rewrite 软失效本人项目子树记忆（三段 personal:alice:lingtai）"
    );
    assert_eq!(
        lt.store.get_memory(&mb.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "alice 的 Rewrite 不得软失效 bob 的记忆（跨租户隔离）"
    );

    // bootstrap 超管（单 token 形态 → 身份 "default"）：capture 落 default 租户
    let resp = bearer_json(
        &app,
        "tok-m18-bootstrap",
        "/api/capture",
        &cap("s-boot", "bootstrap 的会话流水"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(
        lt.store
            .latest_transcript_for("default", "mac-iso", "s-boot")
            .await
            .unwrap()
            .is_some(),
        "单 token 身份 default → owner=default（R-M18-2）"
    );
}

/// 未鉴权 capture → owner='default'（R-M18-2 零漂移锚点；既有 capture
/// 用例的行为锁定，现状断言不动——本用例显式断言 owner 列取值）。
#[tokio::test]
async fn capture_unauthenticated_owner_is_default() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let resp = post_json(
        &app,
        "/api/capture",
        r#"{"kind":"transcript","payload":{"machine":"mac-d","project":"lingtai",
            "session_id":"s-d","agent":"claude","content":"未鉴权部署的会话流水"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let conn = rusqlite::Connection::open_with_flags(
        dir.path().join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let owner: String = conn
        .query_row("SELECT owner FROM transcripts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(owner, "default", "未鉴权 capture 恒落 default 租户");
}

#[tokio::test]
async fn index_view_endpoint_caps_lines() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    for i in 0..8 {
        let resp = post_json(
            &app,
            "/api/memories",
            &format!(r#"{{"type":"episodic","title":"第{i}条","body":"索引视图演示内容 {i}"}}"#),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
    }

    let resp = get(&app, "/api/index?scope=personal:hjx&max_lines=5").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/markdown"
    );
    let body = body_string(resp.into_body()).await;
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 5, "max_lines 截断生效");
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with("- [") && l.contains("memories/"))
    );

    // 缺省 max_lines=200：8 条全量
    let resp = get(&app, "/api/index?scope=personal:hjx").await;
    let body = body_string(resp.into_body()).await;
    assert_eq!(body.lines().count(), 8);
}
#[tokio::test]
async fn backup_loop_keeps_most_recent() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let task = tokio::spawn(backup_loop(lt, 1, 2)); // 1s 间隔，只保留 2 份

    let backups = dir.path().join("backups");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen: std::collections::HashSet<String> = Default::default();
    // M4-A2（M3 终审 Info-2，flaky 修）：确定性收敛条件 = 已观察到 ≥3 个
    // 快照名 **且** 盘上文件数已回落到 ≤keep（第 3 份快照的 prune 已完成）。
    // 旧写法见名即 abort，会撞进「第 3 快照已落盘、prune 未跑」的窗口，
    // 把 3 份超 keep 文件留给终态断言。改在 prune 完成后的稳定段（下一份
    // 快照最早也要 1s 后才写）abort，终态断言不再依赖竞态时序。
    loop {
        if let Ok(rd) = std::fs::read_dir(&backups) {
            for e in rd.flatten() {
                if let Some(n) = e.file_name().to_str()
                    && n.starts_with("lingtai-")
                    && n.ends_with(".db")
                {
                    seen.insert(n.to_string());
                }
            }
        }
        let on_disk = std::fs::read_dir(&backups)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_str()
                            .is_some_and(|n| n.starts_with("lingtai-") && n.ends_with(".db"))
                    })
                    .count()
            })
            .unwrap_or(0);
        if seen.len() >= 3 && on_disk <= 2 {
            break; // prune 已完成：此刻起 1s 内不会有新快照落盘
        }
        assert!(
            Instant::now() < deadline,
            "30s 内应观察到 ≥3 个快照且 prune 收敛到 ≤keep，\
             实际 seen={seen:?} on_disk={on_disk}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    task.abort();
    assert!(seen.len() >= 3, "30s 内应观察到 ≥3 个快照，实际 {seen:?}");

    // 收敛后：文件数 ≤ keep，且最新（字典序最大）仍在
    let mut current: Vec<String> = std::fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("lingtai-") && n.ends_with(".db"))
        .collect();
    current.sort();
    assert!(current.len() <= 2, "超出 keep 应被清理，实际 {current:?}");
    let latest = seen.iter().max().unwrap().clone();
    assert!(
        current.contains(&latest),
        "最新快照 {latest} 应保留，现存 {current:?}"
    );
}

#[tokio::test]
async fn mcp_http_mount_initialize_and_delete() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 无会话 POST initialize → 建会话 + SSE 返回 initialize 结果
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "serve-test", "version": "0"}
        }
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .body(Body::from(init.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let sid = resp
        .headers()
        .get("mcp-session-id")
        .expect("initialize 应下发会话 id")
        .clone();
    let body = body_string(resp.into_body()).await;
    assert!(
        body.contains("lingtai"),
        "initialize 结果应含服务器信息：{body}"
    );

    // DELETE 会话 → 202
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/mcp")
                .header("mcp-session-id", sid)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::ACCEPTED);

    // 非 MCP 方法/路径不受影响：REST 仍可用
    let resp = get(&app, "/api/search?q=x").await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[test]
fn serve_config_defaults_and_minimal_toml() {
    // 空 TOML → 全默认
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert_eq!(cfg, ServeConfig::default());
    assert_eq!(cfg.server.bind, "0.0.0.0:8420");
    assert_eq!(cfg.storage.data_dir, "./data");
    assert_eq!(cfg.backup.strategy, "snapshot");
    assert_eq!(cfg.backup.interval_secs, 300);
    assert_eq!(cfg.backup.keep, 24);

    // 最小化片段（只给一个键）也可解析
    let cfg: ServeConfig = toml::from_str("[server]\nbind = \"127.0.0.1:9999\"\n").unwrap();
    assert_eq!(cfg.server.bind, "127.0.0.1:9999");
    assert_eq!(cfg.storage.data_dir, "./data");
}

/// M36（spec §A3）`[search.type_weights]` type 路由权重配置面：缺省无
/// 子表 = None = identity 全 1（现状逐字节零漂移——M12 教训：读数出来
/// 前不动生产缺省，评测臂经 `LINGTAI_EVAL_EXTRA_TOML` 显式开）；显式
/// 子表解析进 cfg（未给键槽位 = 1）；坏值（0 / 负 / NaN）与非法 type
/// 名 TOML 解析即拒（配置错误明确报错，沿 `hybrid_recall` 负值拒先例）。
#[test]
fn serve_config_type_weights_parse_and_domain_validation() {
    // 缺省：无子表 → None = identity（注入形态全 1）
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert_eq!(cfg, ServeConfig::default(), "空 TOML 全默认仍成立");
    assert!(cfg.search.type_weights.is_none());
    assert!(cfg.search.type_weights().is_identity());

    // 段缺失（[search] 在场但无子表）→ 同缺省
    let cfg: ServeConfig = toml::from_str("[search]\nrrf_k = 120\n").unwrap();
    assert!(cfg.search.type_weights.is_none());
    assert!(cfg.search.type_weights().is_identity());

    // 显式子表：单键进 cfg，未给键槽位 = 1（identity）
    let cfg: ServeConfig = toml::from_str("[search.type_weights]\nsemantic = 1.5\n").unwrap();
    let tw = cfg.search.type_weights();
    assert_eq!(tw.semantic, 1.5);
    assert_eq!(tw.episodic, 1.0);
    assert_eq!(tw.procedural, 1.0);
    assert_eq!(tw.feedback, 1.0);
    assert_eq!(tw.user, 1.0);
    assert!(!tw.is_identity(), "semantic 偏 1 → 非 identity");

    // 五键齐备全解析
    let cfg: ServeConfig = toml::from_str(
        "[search.type_weights]\nepisodic = 0.8\nsemantic = 1.5\nprocedural = 1.2\n\
         feedback = 2.0\nuser = 1.7\n",
    )
    .unwrap();
    let tw = cfg.search.type_weights();
    assert_eq!(
        (
            tw.episodic,
            tw.semantic,
            tw.procedural,
            tw.feedback,
            tw.user
        ),
        (0.8, 1.5, 1.2, 2.0, 1.7)
    );

    // 全 1 显式子表 = identity（零漂移等价缺省）
    let cfg: ServeConfig = toml::from_str(
        "[search.type_weights]\nepisodic = 1.0\nsemantic = 1.0\nprocedural = 1.0\n\
         feedback = 1.0\nuser = 1.0\n",
    )
    .unwrap();
    assert!(cfg.search.type_weights().is_identity());

    // 坏值：≤0 解析即拒（0 = 全灭该 type 属配置错误，非合法关闭态——
    // 关闭态 = 不给键 = 1）
    assert!(
        toml::from_str::<ServeConfig>("[search.type_weights]\nepisodic = 0\n").is_err(),
        "episodic = 0 拒"
    );
    assert!(
        toml::from_str::<ServeConfig>("[search.type_weights]\nsemantic = -1.5\n").is_err(),
        "负值拒"
    );
    assert!(
        toml::from_str::<ServeConfig>("[search.type_weights]\nuser = nan\n").is_err(),
        "NaN 拒（非正浮点）"
    );
    assert!(
        toml::from_str::<ServeConfig>("[search.type_weights]\nfeedback = inf\n").is_err(),
        "inf 拒（F-3：inf 分被 serde_json 序列化成 null 的退化边角——拒绝优于接受）"
    );
    assert!(
        toml::from_str::<ServeConfig>("[search.type_weights]\nsemantic = 1e39\n").is_err(),
        "f32 饱和带宽拒（终审 L-3：> f32::MAX 的有限值在打分侧 as f32 饱和成 inf——解析期一并拒）"
    );
    assert!(
        toml::from_str::<ServeConfig>("[search.type_weights]\nsemantic = 3.0e38\n").is_ok(),
        "f32::MAX 内的合法大值放行（上界含边界值本身）"
    );
    // 非法 type 名拒（五 type 显式键集外不收——deny_unknown_fields）
    assert!(
        toml::from_str::<ServeConfig>("[search.type_weights]\nfoo = 1.5\n").is_err(),
        "非法 type 名拒"
    );
}

#[test]
fn serve_config_llm_sections_optional_and_parse() {
    // 降级铁则：无 [llm] 段 → 两能力都关（None），解析不报错
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert_eq!(cfg.llm.chat, None);
    assert_eq!(cfg.llm.embedding, None);

    // 两段齐备 → 解析出完整配置（api_key 可省）
    let cfg: ServeConfig = toml::from_str(
        r#"
[llm.chat]
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5:14b"
api_key = "sk-test"

[llm.embedding]
base_url = "http://127.0.0.1:11435/v1"
model = "bge-m3"
"#,
    )
    .unwrap();
    let chat = cfg.llm.chat.expect("llm.chat");
    assert_eq!(chat.base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(chat.model, "qwen2.5:14b");
    assert_eq!(chat.api_key.as_deref(), Some("sk-test"));
    let emb = cfg.llm.embedding.expect("llm.embedding");
    assert_eq!(emb.base_url, "http://127.0.0.1:11435/v1");
    assert_eq!(emb.model, "bge-m3");
    assert_eq!(emb.api_key, None);

    // 仅一项 → 另一项保持关闭（互不影响）
    let cfg: ServeConfig =
        toml::from_str("[llm.chat]\nbase_url = \"http://x/v1\"\nmodel = \"m\"\n").unwrap();
    assert!(cfg.llm.chat.is_some());
    assert_eq!(cfg.llm.embedding, None);

    // M2-9：[llm.reranker] 独立可选（条件精排语义）；缺省 None，api_key 可省
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert_eq!(cfg.llm.reranker, None);
    let cfg: ServeConfig =
        toml::from_str("[llm.reranker]\nbase_url = \"http://127.0.0.1:8080\"\n").unwrap();
    let rr = cfg.llm.reranker.expect("llm.reranker");
    assert_eq!(rr.base_url, "http://127.0.0.1:8080");
    assert_eq!(rr.api_key, None);
    // 只有 reranker、无 embedding：互不影响（向量召回关、精排开都是合法态）
    assert_eq!(cfg.llm.embedding, None);
}

/// 以线程局部默认 subscriber 跑一次能力日志，返回捕获到的输出。
fn capture_llm_log(cfg: &ServeConfig) -> String {
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    tracing::dispatcher::with_default(&tracing::Dispatch::new(sub), || {
        lingtai_server::log_llm_capabilities(cfg);
    });
    String::from_utf8(buf.0.lock().unwrap().clone()).unwrap()
}

fn llm_cfg(chat: bool, embedding: bool) -> ServeConfig {
    let mut cfg = ServeConfig::default();
    if chat {
        cfg.llm.chat = Some(lingtai_llm::ChatCfg {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5:14b".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        });
    }
    if embedding {
        cfg.llm.embedding = Some(lingtai_llm::EmbedCfg {
            base_url: "http://127.0.0.1:11435/v1".into(),
            model: "bge-m3".into(),
            api_key: None,
            dims: None,
            query_prefix: None,
            timeout_secs: None,
        });
    }
    cfg
}

#[test]
fn llm_log_path_both_ready() {
    let out = capture_llm_log(&llm_cfg(true, true));
    assert!(out.contains("llm.chat ready"), "{out}");
    assert!(out.contains("llm.embedding ready"), "{out}");
    assert!(!out.contains("dream 将跳过"), "{out}");
    assert!(!out.contains("向量召回关闭"), "{out}");
}

#[test]
fn llm_log_path_chat_only() {
    let out = capture_llm_log(&llm_cfg(true, false));
    assert!(out.contains("llm.chat ready"), "{out}");
    assert!(out.contains("向量召回关闭：未配置 llm.embedding"), "{out}");
    assert!(!out.contains("dream 将跳过"), "{out}");
}

#[test]
fn llm_log_path_none_configured() {
    let out = capture_llm_log(&llm_cfg(false, false));
    // 无 chat 只关 LLM 四级
    assert!(
        out.contains("dream LLM 四级将跳过：未配置 llm.chat"),
        "{out}"
    );
    assert!(out.contains("向量召回关闭：未配置 llm.embedding"), "{out}");
    assert!(!out.contains("ready"), "{out}");
}

// ---- M2-6：审核/版本端点（PATCH / status / versions / rollback / 列表） ----

/// 建一条记忆返回 id（走 REST add：status=pending、scope=personal:hjx）。
async fn add_memory_id(app: &axum::Router, body: &str) -> String {
    let resp = post_json(app, "/api/memories", body).await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    json_body(resp).await["id"].as_str().unwrap().to_string()
}

/// M109/R7-E：search offset 翻页窗（融合排序完成后裁窗）——
/// 页间不重叠、并集 = 全集；零 offset 幂等（truncate 幂等）。
#[tokio::test]
async fn search_endpoint_offset_pages_deterministically() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let mut ids = Vec::new();
    for i in 0..3 {
        let id = add_memory_id(
            &app,
            &format!("{{\"type\":\"episodic\",\"body\":\"翻页检索锚 正文第{i}条互异尾巴词\"}}"),
        )
        .await;
        let resp = req_json(
            &app,
            "POST",
            &format!("/api/memories/{id}/status"),
            r#"{"status":"active","reason":"seed"}"#,
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        ids.push(id);
    }
    let ids_of = |v: serde_json::Value| -> Vec<String> {
        v["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["id"].as_str().unwrap().to_string())
            .collect()
    };
    let sorted = |mut v: Vec<String>| -> Vec<String> {
        v.sort();
        v
    };

    // 第一页（limit=2）：命中 2 条
    let resp = get(&app, "/api/search?q=%E6%A3%80%E7%B4%A2&limit=2").await; // q=检索
    assert_eq!(resp.status(), StatusCode::OK);
    let page1 = ids_of(json_body(resp).await);
    assert_eq!(page1.len(), 2);

    // 第二页（offset=2）：恰为剩余 1 条，与第一页不重叠
    let resp = get(&app, "/api/search?q=%E6%A3%80%E7%B4%A2&limit=2&offset=2").await;
    let page2 = ids_of(json_body(resp).await);
    assert_eq!(page2.len(), 1);
    assert!(
        !page1.contains(&page2[0]),
        "页间不重叠: page1={page1:?} page2={page2:?}"
    );
    // 并集 = 全集
    let mut all = page1.clone();
    all.extend(page2);
    assert_eq!(sorted(all), sorted(ids.clone()), "并集 = 全集");

    // offset 超界 → 空集
    let resp = get(&app, "/api/search?q=%E6%A3%80%E7%B4%A2&limit=2&offset=99").await;
    assert_eq!(ids_of(json_body(resp).await).len(), 0);

    // 零 offset 幂等：与无参数同形（3 条全量）
    let resp = get(&app, "/api/search?q=%E6%A3%80%E7%B4%A2&offset=0").await;
    assert_eq!(ids_of(json_body(resp).await).len(), 3);
}

async fn versions_of(app: &axum::Router, id: &str) -> serde_json::Value {
    let resp = get(app, &format!("/api/memories/{id}/versions")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    json_body(resp).await
}

#[tokio::test]
async fn patch_updates_fields_and_bumps_versions() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let id = add_memory_id(
        &app,
        r#"{"type":"episodic","title":"原标题","body":"原正文","tags":["a"]}"#,
    )
    .await;

    // PATCH：出现的字段更新，未出现的保留旧值；actor 取 x-lingtai-actor
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"title":"新标题","body":"改写后的正文内容超过十字","tags":["x","y"],
            "confidence":0.9,"type":"semantic"}"#,
        Some("human:hjx"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let patched = json_body(resp).await;
    assert_eq!(patched["id"], id.as_str());
    assert_eq!(patched["title"], "新标题");
    assert_eq!(patched["body"], "改写后的正文内容超过十字");
    assert_eq!(patched["type"], "semantic");
    assert_eq!(patched["confidence"], 0.9);
    assert_eq!(patched["tags"], serde_json::json!(["x", "y"]));
    assert_eq!(patched["scope"], "personal:hjx", "未出现的字段保留旧值");
    assert_eq!(patched["status"], "pending", "状态不经 PATCH");

    // versions：+1（PATCH 前旧行快照），形状 {version_no, actor, reason, at}
    let vs = versions_of(&app, &id).await;
    let arr = vs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["version_no"], 1);
    assert_eq!(arr[0]["actor"], "human:hjx");
    assert_eq!(arr[0]["reason"], "edit via PATCH");
    assert!(arr[0]["at"].as_str().is_some());

    // 部分更新：只给 body，其余保留；缺省 actor → human:anonymous
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"再次改写后的正文也超过十字"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let patched2 = json_body(resp).await;
    assert_eq!(patched2["body"], "再次改写后的正文也超过十字");
    assert_eq!(patched2["title"], "新标题", "未出现的 title 保留");
    let vs = versions_of(&app, &id).await;
    assert_eq!(vs.as_array().unwrap().len(), 2);
    assert_eq!(vs[1]["actor"], "human:anonymous");

    // 校验失败 → 400（semantic 短正文）；未知 type → 400；
    // 不存在的 id → 404；坏 JSON → 4xx
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"type":"semantic","body":"短"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"type":"bogus"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = req_json(
        &app,
        "PATCH",
        "/api/memories/01AAAAAAAAAAAAAAAAAAAAAAAA",
        r#"{"body":"任何正文"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        "{ not json",
        None,
    )
    .await;
    assert!(resp.status().is_client_error());
}

#[tokio::test]
async fn status_endpoint_transitions_and_archived_guard() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let id1 = add_memory_id(
        &app,
        r#"{"type":"episodic","body":"正文包含 alpha 关键词"}"#,
    )
    .await;
    let id2 = add_memory_id(&app, r#"{"type":"episodic","body":"正文包含 beta 关键词"}"#).await;

    // pending → active（批准）；archived 前先确认检索可见
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id1}/status"),
        r#"{"status":"active","reason":"批准"}"#,
        Some("human:hjx"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["status"], "active");
    let resp = get(&app, "/api/search?q=alpha").await;
    assert_eq!(json_body(resp).await["hits"].as_array().unwrap().len(), 1);

    // active → archived：合法；archived 后经索引同步即时不可见（R-M2-4 端到端）
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id1}/status"),
        r#"{"status":"archived"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["status"], "archived");
    let resp = get(&app, "/api/search?q=alpha").await;
    assert!(
        json_body(resp).await["hits"].as_array().unwrap().is_empty(),
        "archived 后不重启即时不可见"
    );

    // archived → 其他一律 422（提示走 rollback），body {"error"}
    for target in ["active", "pending", "conflict"] {
        let resp = req_json(
            &app,
            "POST",
            &format!("/api/memories/{id1}/status"),
            &format!(r#"{{"status":"{target}"}}"#),
            None,
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "archived→{target} 应 422"
        );
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().unwrap().contains("rollback"),
            "422 body 应提示走 rollback：{v}"
        );
    }

    // conflict → active（裁决通过）：合法
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id2}/status"),
        r#"{"status":"conflict"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["status"], "conflict");
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id2}/status"),
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["status"], "active");

    // versions 记录 actor/reason（x-lingtai-actor 传到 versions.actor）
    let vs = versions_of(&app, &id1).await;
    assert_eq!(
        vs.as_array().unwrap().len(),
        2,
        "active 一次 + archived 一次"
    );
    assert_eq!(vs[0]["actor"], "human:hjx");
    assert_eq!(vs[0]["reason"], "批准");
    assert_eq!(vs[1]["actor"], "human:anonymous");

    // 未知 status 值 → 400；不存在 id → 404；坏 JSON → 4xx
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id1}/status"),
        r#"{"status":"bogus"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = req_json(
        &app,
        "POST",
        "/api/memories/01AAAAAAAAAAAAAAAAAAAAAAAA/status",
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id1}/status"),
        "{ not json",
        None,
    )
    .await;
    assert!(resp.status().is_client_error());
}

#[tokio::test]
async fn versions_endpoint_shape_and_empty() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let id = add_memory_id(&app, r#"{"type":"episodic","body":"版本端点形状演示"}"#).await;

    // 无变更 → 空数组（版本链尚未产生）
    let vs = versions_of(&app, &id).await;
    assert_eq!(vs.as_array().unwrap().len(), 0);

    // 一次 status 翻转 → 单条，四个键齐全
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let vs = versions_of(&app, &id).await;
    assert_eq!(vs.as_array().unwrap().len(), 1);
    for key in ["version_no", "actor", "reason", "at"] {
        assert!(vs[0].get(key).is_some(), "版本条目缺键 {key}: {vs}");
    }

    // 未知 id → 200 空数组（无版本即无记录，不报 404）
    let resp = get(&app, "/api/memories/01AAAAAAAAAAAAAAAAAAAAAAAA/versions").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn rollback_endpoint_restores_and_snapshots_current() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let id = add_memory_id(&app, r#"{"type":"episodic","body":"第一版正文内容"}"#).await;

    // v1 = pending 行；→ active；PATCH 改 body → v2 = (active, 第一版)
    req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
        Some("human:hjx"),
    )
    .await;
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"第二版正文内容"}"#,
        Some("human:editor"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(versions_of(&app, &id).await.as_array().unwrap().len(), 2);

    // → archived（v3 = (active, 第二版)），随后 rollback/2 复活：active + 第一版内容
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"archived"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/rollback/2"),
        "",
        Some("human:reviewer"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "archived 复活走 rollback（422 的正门）"
    );
    let dto = json_body(resp).await;
    assert_eq!(dto["status"], "active", "快照整体覆盖：状态随快照还原");
    assert_eq!(dto["body"], "第一版正文内容", "内容随快照还原");

    // versions 再快照当前（archived 行）：链 +1，actor/reason 记录回滚动作
    let vs = versions_of(&app, &id).await;
    let arr = vs.as_array().unwrap();
    assert_eq!(arr.len(), 4);
    assert_eq!(vs[3]["actor"], "human:reviewer");
    assert!(
        vs[3]["reason"].as_str().unwrap().contains("rollback"),
        "reason 应说明回滚：{vs}"
    );

    // 检索可见性随回滚恢复（R-M2-4 端到端：archived 0 命中 → 回滚后命中）
    let resp = get(&app, "/api/search?q=%E7%AC%AC%E4%B8%80%E7%89%88").await; // q=第一版
    assert_eq!(json_body(resp).await["hits"].as_array().unwrap().len(), 1);

    // 回滚到不存在的版本 → 404；不存在的记忆 → 404；非数字 version_no → 4xx
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/rollback/99"),
        "",
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = req_json(
        &app,
        "POST",
        "/api/memories/01AAAAAAAAAAAAAAAAAAAAAAAA/rollback/1",
        "",
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/rollback/notanumber"),
        "",
        None,
    )
    .await;
    assert!(resp.status().is_client_error());
}

// ---- M57 Part B：GET /api/memories/{id}?at=——as-of 历史读（additive） ----

/// as-of 测试链夹具：add（v1 初态=原标题）→ PATCH×2 造两条快照（v1=原
/// 标题 / v2=新标题），当前行=终标题。两次 PATCH 间隔 2ms 保证快照 at
/// 严格递增。返回 (id, at1, at2)——atK 即 GET versions 第 K 条的 at 原串
///（store 侧本就是归一定宽串，恒等回查即 T == at(vK) 边界用例）。
async fn asof_chain(app: &axum::Router) -> (String, String, String) {
    let id = add_memory_id(
        app,
        r#"{"type":"episodic","title":"原标题","body":"初态正文超过十字长度"}"#,
    )
    .await;
    let resp = req_json(
        app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"title":"新标题","body":"第一次改写后的正文长度充足"}"#,
        Some("human:hjx"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(2)).await; // 快照 at 严格递增
    let resp = req_json(
        app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"title":"终标题","body":"第二次改写后的正文长度充足"}"#,
        Some("human:hjx"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let vs = versions_of(app, &id).await;
    let arr = vs.as_array().unwrap();
    assert_eq!(arr.len(), 2, "两次 PATCH 应各留一条快照");
    (
        id,
        arr[0]["at"].as_str().expect("v1 at 在场").to_string(),
        arr[1]["at"].as_str().expect("v2 at 在场").to_string(),
    )
}

/// 断言组 1：?at= 定界三区间 + 边界 + as_of/as_of_version 双键——快照
/// 命中回 version_no；T == at(末条快照) 与远未来 → 当前行且 as_of_version
/// 为 JSON null；as_of 回显归一 UTC 定宽串（含 +08:00 偏移形态归一）。
#[tokio::test]
async fn get_memory_asof_param_intervals_and_keys() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let (id, at1, at2) = asof_chain(&app).await;

    // T < at(v1) → v1 初态：version_no=1、原标题
    let resp = get(&app, &format!("/api/memories/{id}?at=2000-01-01T00:00:00Z")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], id.as_str());
    assert_eq!(v["title"], "原标题", "T < at(v1) → v1 初态");
    assert_eq!(v["as_of_version"], 1, "快照命中回 version_no");
    assert_eq!(
        v["as_of"], "2000-01-01T00:00:00.000000000Z",
        "as_of 回显归一 UTC 定宽串"
    );

    // +08:00 偏移形态 → 归一到同一 UTC 串（回显与定界同源）
    let resp = get(
        &app,
        &format!("/api/memories/{id}?at=2000-01-01T08:00:00%2B08:00"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        v["as_of"], "2000-01-01T00:00:00.000000000Z",
        "偏移形态归一 UTC"
    );
    assert_eq!(v["as_of_version"], 1, "同一时刻定界不受入参时区影响");

    // T == at(v1) 原串恒等回查 → 严格大于 → v2 形态
    let resp = get(&app, &format!("/api/memories/{id}?at={at1}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["as_of_version"], 2, "T == at(v1) → v2 形态（严格大于）");
    assert_eq!(v["title"], "新标题");
    assert_eq!(v["as_of"], at1.as_str(), "原串归一恒等回显");

    // T == at(末条快照) → 当前行：as_of_version 为 JSON null
    let resp = get(&app, &format!("/api/memories/{id}?at={at2}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v["as_of_version"].is_null(), "当前行 → as_of_version null");
    assert_eq!(v["title"], "终标题", "T == at(末条) → 当前行形态");
    assert_eq!(v["as_of"], at2.as_str());

    // 远未来 → 当前行同上
    let resp = get(&app, &format!("/api/memories/{id}?at=2999-01-01T00:00:00Z")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v["as_of_version"].is_null());
    assert_eq!(v["title"], "终标题");
}

/// 断言组 2：无 at（及无关查询参）→ 响应体不含 as_of/as_of_version 两键
///（缺省零漂移——DTO 形态原样，双键只在 at 在场时组装）。
#[tokio::test]
async fn get_memory_no_at_omits_asof_keys() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let (id, _, _) = asof_chain(&app).await;

    let resp = get(&app, &format!("/api/memories/{id}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("as_of").is_none(), "无 at 不追加 as_of 键（零漂移）");
    assert!(
        v.get("as_of_version").is_none(),
        "无 at 不追加 as_of_version 键（零漂移）"
    );
    assert_eq!(v["title"], "终标题", "DTO 其余形态原样");

    // 无关查询参不被新增 Query 提取器拒绝（既有调用方兼容）
    let resp = get(&app, &format!("/api/memories/{id}?foo=bar")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("as_of").is_none());
}

/// 断言组 3：at 校验 400 四形态——空串 / 纯空白（R-FU-2 严格式文案）、
/// 非 RFC3339、缺时区（沿 since/until 的 normalize_bound 口径）。
#[tokio::test]
async fn get_memory_at_validation_400s() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let (id, _, _) = asof_chain(&app).await;

    for (label, suffix) in [
        ("空串", "?at="),
        ("纯空白", "?at=%20%20"),
        ("非 RFC3339", "?at=not-a-time"),
        ("缺时区", "?at=2026-11-01T00:00:00"),
    ] {
        let resp = get(&app, &format!("/api/memories/{id}{suffix}")).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "at {label} 应 400");
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().unwrap().contains("parameter `at`"),
            "{label} 错误文案应指向 at 参数：{v}"
        );
    }
    // 空串 → R-FU-2 严格式文案（与 since/until 同形）
    let resp = get(&app, &format!("/api/memories/{id}?at=")).await;
    let v = json_body(resp).await;
    assert_eq!(
        v["error"],
        "parameter `at` must not be empty; omit it to disable the filter"
    );
    // 缺时区 → RFC3339 带时区强制文案（normalize_bound 同款）
    let resp = get(&app, &format!("/api/memories/{id}?at=2026-11-01T00:00:00")).await;
    let v = json_body(resp).await;
    let msg = v["error"].as_str().unwrap();
    assert!(
        msg.contains("must be RFC3339 with a timezone offset"),
        "缺时区文案：{msg}"
    );
}

/// 断言组 4：未知 id 带 at → 404（沿既有 not found 文案）。
#[tokio::test]
async fn get_memory_asof_unknown_id_404() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let resp = get(
        &app,
        "/api/memories/01AAAAAAAAAAAAAAAAAAAAAAAA?at=2000-01-01T00:00:00Z",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let v = json_body(resp).await;
    assert_eq!(
        v["error"], "memory 01AAAAAAAAAAAAAAAAAAAAAAAA not found",
        "404 文案沿既有形态"
    );
}

/// 断言组 5：reader 门在 as-of 分支同判——跨 scope 普通读者带 at → 403
///（在场条目越权，与无 at 现状同形态）；bootstrap 超管带 at 旁路 → 200
/// + 双键（单条无快照链 → as-of 即当前行，null）。
#[tokio::test]
async fn get_memory_asof_reader_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), "tok-m18-bootstrap");
    // personal:carol 直落一条（门判定只看条目 scope；无鉴权链路外造数）
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:carol".into(),
            title: Some("他人库条目标题".into()),
            body: "跨 scope 读者门测试正文长度充足".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let mallory = create_user_via_api(&app, "tok-m18-bootstrap", "mallory", false).await;

    // 现状锚：无 at 跨 scope → 403（既有门形态）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/memories/{}", m.id))
                .header(header::AUTHORIZATION, format!("Bearer {mallory}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "无 at 现状：跨 scope 403"
    );

    // 带 at 同判 403（as-of 分支不因历史读绕门）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/memories/{}?at=2999-01-01T00:00:00Z", m.id))
                .header(header::AUTHORIZATION, format!("Bearer {mallory}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "as-of 分支同门 403");

    // 超管旁路 → 200 + 双键（当前行 null）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/memories/{}?at=2999-01-01T00:00:00Z", m.id))
                .header(
                    header::AUTHORIZATION,
                    "Bearer tok-m18-bootstrap".to_string(),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "超管旁路恒通");
    let v = json_body(resp).await;
    assert_eq!(v["id"], m.id.as_str());
    assert!(v["as_of_version"].is_null(), "无快照链 as-of → 当前行 null");
    assert_eq!(v["as_of"], "2999-01-01T00:00:00.000000000Z");
}

/// 断言组 6：quiet——带 at 读（快照命中/当前行两路）不触
/// last_accessed_at；无 at 现状仍触（lt.get 的 recency 语义对照锚）。
#[tokio::test]
async fn get_memory_asof_quiet_no_recency_touch() {
    let dir = DataDir::new();
    let state = test_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);
    let (id, at1, _) = asof_chain(&app).await;

    // 无 at 现状锚：lt.get 触 recency → last_accessed_at 由 None 落值
    let resp = get(&app, &format!("/api/memories/{id}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let touched = lingtai_store::backend::StoreBackend::get_memory_quiet(&*lt.store, &id)
        .await
        .unwrap()
        .expect("行在场")
        .last_accessed_at;
    assert!(touched.is_some(), "无 at 现状触 recency（对照锚）");

    // 带 at 两路（快照命中 + 当前行）后 last_accessed_at 原值不动
    tokio::time::sleep(Duration::from_millis(5)).await; // 若误触即变值的观察窗
    for suffix in [
        format!("?at={at1}"),                   // 快照命中路
        "?at=2999-01-01T00:00:00Z".to_string(), // 当前行路
    ] {
        let resp = get(&app, &format!("/api/memories/{id}{suffix}")).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
    let after = lingtai_store::backend::StoreBackend::get_memory_quiet(&*lt.store, &id)
        .await
        .unwrap()
        .expect("行在场")
        .last_accessed_at;
    assert_eq!(
        after, touched,
        "as-of 两路径均 quiet——last_accessed_at 不动"
    );
}

#[tokio::test]
async fn list_memories_endpoint_filters_and_limit() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let a = add_memory_id(&app, r#"{"type":"episodic","body":"列表过滤演示甲"}"#).await;
    let b = add_memory_id(
        &app,
        r#"{"type":"semantic","body":"列表过滤演示乙超过十字","scope":"team:eng"}"#,
    )
    .await;
    let c = add_memory_id(&app, r#"{"type":"episodic","body":"列表过滤演示丙"}"#).await;
    // b 批准为 active（区分 status 过滤）
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{b}/status"),
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // 全量（含 pending/active；审核端点不按可见性过滤），形状为 Dto 数组
    let resp = get(&app, "/api/memories").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert!(
        arr.iter()
            .all(|d| d.get("id").is_some() && d.get("status").is_some())
    );

    // 三参过滤可组合
    let resp = get(&app, "/api/memories?type=episodic").await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 2);
    let resp = get(&app, "/api/memories?status=active").await;
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["id"], b.as_str());
    let resp = get(&app, "/api/memories?scope=team:eng").await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 1);
    let resp = get(
        &app,
        "/api/memories?type=episodic&status=pending&scope=personal:hjx",
    )
    .await;
    let v = json_body(resp).await;
    let ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(
        ids.contains(&a.as_str()) && ids.contains(&c.as_str()),
        "a/c 均在：{ids:?}"
    );
    let resp = get(&app, "/api/memories?type=episodic&status=pending").await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 2);

    // limit：默认 100；显式生效；0 钳制 ≥1
    let resp = get(&app, "/api/memories?limit=2").await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 2);
    let resp = get(&app, "/api/memories?limit=0").await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 1);

    // 未知 type/status 取值 → 400
    let resp = get(&app, "/api/memories?type=bogus").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = get(&app, "/api/memories?status=bogus").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn list_memories_endpoint_rejects_empty_filter_params() {
    // R-FU-2 严格式：type/status/scope 出现但为空串（或纯空白）一律 400
    // ——与省略参数（不过滤）严格区分，三者语义统一
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    for q in [
        "type=",
        "status=",
        "scope=",
        "type=%20",
        "status=%20",
        "scope=%20",
    ] {
        let resp = get(&app, &format!("/api/memories?{q}")).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "空串参数 {q:?} 必须统一 400"
        );
    }
    // 对照：省略参数 → 200 全量（不过滤语义不受影响）
    let resp = get(&app, "/api/memories").await;
    assert_eq!(resp.status(), StatusCode::OK);
}

/// M108 source= 前缀过滤（窄路径）：命中/无命中/status 组合/空串
/// 400/与除 status 外过滤参数互斥 400。
#[tokio::test]
async fn list_memories_endpoint_source_prefix_filter() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    // 三行语料（personal:hjx/pending）：
    // row1/row2 同前缀异 hash（前缀命中），row3 异机不命中
    let mut ids = Vec::new();
    for (tag, sources) in [
        ("甲", vec!["lt:t:mac1:s-1:hash111111111111"]),
        ("乙", vec!["lt:t:mac1:s-1:hash222222222222"]),
        ("丙", vec!["lt:t:mac9:s-9:hash333333333333"]),
    ] {
        let m = st
            .lt
            .add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".to_string(),
                title: Some(format!("溯源标题{tag}")),
                body: format!("溯源REST锚 正文{tag}"),
                confidence: 0.6,
                status: MemoryStatus::Pending,
                tags: vec![],
                sources: sources.iter().map(|s| s.to_string()).collect(),
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        ids.push(m.id);
    }
    let app = build_router(st);

    // 前缀命中两行
    let resp = get(&app, "/api/memories?source=lt%3At%3Amac1%3As-1%3A").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let got: Vec<String> = json_body(resp)
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(got.len(), 2);
    assert!(got.contains(&ids[0]) && got.contains(&ids[1]), "甲/乙命中");

    // 无命中空集
    let resp = get(&app, "/api/memories?source=lt%3At%3Amac1%3As-none%3A").await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 0);

    // status 可组合
    let resp = get(
        &app,
        "/api/memories?source=lt%3At%3Amac1%3As-1%3A&status=pending",
    )
    .await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 2);

    // 空串 400（六参口径统一）
    let resp = get(&app, "/api/memories?source=").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 与除 status 外的过滤参数互斥 → 400
    for q in [
        "type=episodic",
        "scope=personal%3Ahjx",
        "tags=x",
        "since=2026-01-01T00%3A00%3A00Z",
        "until=2026-12-31T00%3A00%3A00Z",
        "include_expired=true",
    ] {
        let resp = get(&app, &format!("/api/memories?source=lt%3At%3A&{q}")).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "source 与 {q:?} 组合必须 400"
        );
    }
}

#[tokio::test]
async fn list_memories_endpoint_offset_pages_deterministically() {
    // 可选 offset（缺省 0，向后兼容）：与 limit 组合做分页窗口，
    // 页间接缝无重叠无遗漏；offset 超界 → 空集
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let mut ids = Vec::new();
    for i in 0..3 {
        ids.push(
            add_memory_id(
                &app,
                &format!("{{\"type\":\"episodic\",\"body\":\"分页演示第{i}条\"}}"),
            )
            .await,
        );
    }

    // 第一页（offset 缺省 = 0）
    let resp = get(&app, "/api/memories?limit=2").await;
    let page1: Vec<String> = json_body(resp)
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(page1.len(), 2);

    // 第二页（offset=2）：恰为剩余 1 条，与前页不重叠
    let resp = get(&app, "/api/memories?limit=2&offset=2").await;
    let page2: Vec<String> = json_body(resp)
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(page2.len(), 1);
    assert!(
        !page1.contains(&page2[0]),
        "页间不得重叠：{page1:?} vs {page2:?}"
    );
    let mut union = page1.clone();
    union.extend(page2);
    assert_eq!(union.len(), 3, "两页合并应覆盖全部 3 条");

    // offset 超界 → 空集（200）
    let resp = get(&app, "/api/memories?limit=2&offset=99").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 0);
}

// ---- M2-7：UI 审核队列 / 编辑 / 状态 / 版本回滚（零 JS 纯 form，PRG） ----
// （UI 断言面四件 helper ui_state/ui_mem/post_form/page_string 随 Rust 版
//   审核队列页退役移除——2026-12-01 静态前端转型收口）

#[tokio::test]
async fn status_endpoint_default_reason_is_meaningful() {
    // T6-M3：缺省（或空串）reason 不落空串进版本链，改落实义默认
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let id = add_memory_id(
        &app,
        r#"{"type":"episodic","body":"缺省 reason 的状态翻转"}"#,
    )
    .await;

    // 不带 reason → 版本链落 "status change via REST"
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let vs = versions_of(&app, &id).await;
    let last = vs.as_array().unwrap().last().unwrap();
    assert_eq!(last["reason"], "status change via REST");

    // 显式 reason 原样透传
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"conflict","reason":"复核发现矛盾"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let vs = versions_of(&app, &id).await;
    let last = vs.as_array().unwrap().last().unwrap();
    assert_eq!(last["reason"], "复核发现矛盾");

    // 空串 reason 视同缺省
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active","reason":""}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let vs = versions_of(&app, &id).await;
    let last = vs.as_array().unwrap().last().unwrap();
    assert_eq!(last["reason"], "status change via REST");
}
fn embedder_for(base: &str) -> Embedder {
    Embedder::new(&EmbedCfg {
        base_url: base.to_string(),
        model: "test-embed-model".to_string(),
        api_key: None,
        dims: None,
        query_prefix: None,
        timeout_secs: None,
    })
    .unwrap()
}

/// 建 state 并挂 embedder（返回 lt 供断言）。dims=2：全部嵌入 mock 与
/// 手工种子向量均为 2 维（R-M3-6：vec0 表维度 open 时固定）。
fn state_with_embedder(dir: &Path, embedder: Option<Embedder>) -> (Arc<Lingtai>, axum::Router) {
    let lt = Arc::new(Lingtai::open_with_dims(dir, 2).unwrap());
    lt.set_embedder(embedder);
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    let app = build_router(AppState {
        system_config: Default::default(),
        lt: lt.clone(),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });
    (lt, app)
}

#[tokio::test]
async fn rest_save_embeds_inline_and_survives_embed_failure() {
    // 成功路：wiremock 假 embeddings 精确匹配保存文本 → 201 响应后向量行已存在
    let dir = DataDir::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["连接池正文：使用 pgbouncer 托管"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.5, 0.5]}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"episodic","body":"连接池正文：使用 pgbouncer 托管"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let vecs = lt.store.get_all_vectors().await.unwrap();
    assert_eq!(vecs.len(), 1, "save 响应后向量行应已落库（内联 await）");
    assert_eq!(vecs[0].1, 2);
    server.verify().await;
    // 内联重嵌是维护性读：save 落的行不因它带访问时刻（出生不带 recency 信号）
    assert_eq!(
        last_accessed(&lt, &vecs[0].0).await,
        None,
        "save 的内联重嵌不触该行 last_accessed_at"
    );

    // 失败路：embeddings 500 → save 仍成功 + 无向量行（永不因嵌入失败而失败）
    let dir2 = DataDir::new();
    let server500 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
        .mount(&server500)
        .await;
    let (lt2, app2) = state_with_embedder(dir2.path(), Some(embedder_for(&server500.uri())));
    let resp = post_json(
        &app2,
        "/api/memories",
        r#"{"type":"episodic","body":"另一条正文内容"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "嵌入失败不得阻断 save");
    assert!(lt2.store.get_all_vectors().await.unwrap().is_empty());
}

#[tokio::test]
async fn patch_body_change_reembeds_vector() {
    let dir = DataDir::new();
    let server = MockServer::start().await;
    // add：旧正文嵌入
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["第一版正文：使用 pgbouncer"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // PATCH：新正文重新嵌入（覆盖同一向量行）
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["第二版正文：改用 pgcat"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.9, 0.1]}]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"episodic","body":"第一版正文：使用 pgbouncer"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let id = json_body(resp).await["id"].as_str().unwrap().to_string();

    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"第二版正文：改用 pgcat"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let vecs = lt.store.get_all_vectors().await.unwrap();
    assert_eq!(vecs.len(), 1, "重嵌覆盖同一行，不得新增");
    assert_eq!(vecs[0].2, vec![0.9, 0.1], "向量应为新正文的嵌入");
    server.verify().await;
}
/// M4-B1：UI 搜索页（零 JS 不变）切 hybrid——M2-T9 锚场景在 UI 路径成立：
/// 查询与 A 零 BM25 词重叠，仅向量路可召回；GET / 的 HTML 应含 A。
/// 未配置 embedder 时等价 BM25 由 core 层 embedder_none_hybrid_equals_bm25
/// 锚定（hybrid_search 内部降级），UI 只需证明向量路接通。
#[tokio::test]
async fn ui_search_uses_hybrid_vector_recall() {
    let dir = DataDir::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["连接经常耗尽"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.95, 0.15]}]
        })))
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));

    let a = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "数据库连接池要用 pgbouncer".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let b = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "前端构建用 vite 构建".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let _ = b;
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.1, 0.99])
        .await
        .unwrap();

    // 前置（铁证的反面）：同步 BM25 对该查询零命中 → 命中只能来自向量路
    assert!(
        lt.search("连接经常耗尽", &MemFilter::default(), 10)
            .unwrap()
            .is_empty(),
        "前置失败：查询与 A 存在 BM25 词重叠，语料需换词"
    );

    // REST 搜索 q=连接经常耗尽（URL 编码，与静态前端 /app/search 同一
    // hybrid 门面）：命中应含 A（向量路召回）
    let resp = get(
        &app,
        "/api/search?q=%E8%BF%9E%E6%8E%A5%E7%BB%8F%E5%B8%B8%E8%80%97%E5%B0%BD",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp.into_body()).await;
    let dto: serde_json::Value = serde_json::from_str(&body).unwrap();
    let hits = dto["hits"].as_array().unwrap();
    assert!(
        hits.iter()
            .any(|h| h["body"].as_str() == Some("数据库连接池要用 pgbouncer")),
        "REST 搜索应经向量路召回 A（hybrid 接线，静态前端同门面）：{body}"
    );
}

// ---- M4-B3：/api/* 只读响应头 x-lingtai-storage（R-M4-2，doctor 后端探测） ----

/// `/api/*` 响应统一携带 `x-lingtai-storage: sqlite|postgres`（中间件一层，
/// 向后兼容 wire——既有 grep 断言不受影响）；UI 页与 /mcp 不加（只标 REST）。
#[tokio::test]
async fn api_routes_carry_storage_header() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // REST 路由：所有 /api/* 响应带头（M7 起含只读统计端点）
    for uri in [
        "/api/search?q=x",
        "/api/memories",
        "/api/index?max_lines=1",
        "/api/stats",
    ] {
        let resp = get(&app, uri).await;
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        assert_eq!(
            resp.headers()
                .get("x-lingtai-storage")
                .and_then(|v| v.to_str().ok()),
            Some("sqlite"),
            "{uri} 应携带 x-lingtai-storage: sqlite"
        );
    }
    // 404 的 /api 路由同样带头（中间件不挑状态码）
    let resp = get(&app, "/api/memories/01NOPE").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resp.headers()
            .get("x-lingtai-storage")
            .and_then(|v| v.to_str().ok()),
        Some("sqlite"),
        "错误响应同样携带后端头"
    );

    // UI 页与 MCP 挂载不带头（探测面只标 /api/*）；首页现为 303 →
    // 静态前端入口，重定向响应同样不带头
    let resp = get(&app, "/").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert!(
        resp.headers().get("x-lingtai-storage").is_none(),
        "UI 页不加头"
    );
}

#[tokio::test]
async fn rest_search_uses_hybrid_vector_recall() {
    // 与 core 同款语义近邻场景，经 REST /api/search 验证 hybrid 接线：
    // 查询与 A 零 BM25 词重叠，仅向量路可召回
    let dir = DataDir::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["连接经常耗尽"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.95, 0.15]}]
        })))
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));

    let a = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "数据库连接池要用 pgbouncer".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let b = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "前端构建用 vite 构建".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.1, 0.99])
        .await
        .unwrap();

    // q=连接经常耗尽（URL 编码）
    let resp = get(
        &app,
        "/api/search?q=%E8%BF%9E%E6%8E%A5%E7%BB%8F%E5%B8%B8%E8%80%97%E5%B0%BD",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let ids: Vec<&str> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&a.id.as_str()),
        "REST search 走 hybrid：A 应经向量路命中：{ids:?}"
    );
    // wire 形状不变：hits 为 Dto 数组（含 body/type）
    assert!(v["hits"][0]["body"].is_string());
    assert!(v["hits"][0]["type"].is_string());
}

#[tokio::test]
async fn embed_backfill_endpoint_reports_and_idempotent() {
    let dir = DataDir::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    for i in 0..3 {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(format!("回填端点标题{i}")),
            body: format!("回填端点正文编号 {i}，各不相同"),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    }

    // 缺省 batch=32 → 200 {"embedded":3,"errors":0}
    let resp = post_json(&app, "/api/admin/embed-backfill", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["embedded"], 3);
    assert_eq!(v["errors"], 0);
    assert_eq!(v["stale"], 0, "无掉队行：stale 为 0");
    assert_eq!(v["skipped"], 0, "无跳过：skipped 为 0");
    assert_eq!(v["aborted"], false, "跑完整轮：aborted 为 false（键在场）");
    assert_eq!(lt.store.get_all_vectors().await.unwrap().len(), 3);

    // 幂等：再跑 → embedded=0；?batch=2 参数可用；坏 batch → 4xx
    let resp = post_json(&app, "/api/admin/embed-backfill?batch=2", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["embedded"], 0);
    assert_eq!(v["stale"], 0, "幂等轮无掉队行");
    assert_eq!(v["skipped"], 0, "幂等轮无跳过");
    let resp = post_json(&app, "/api/admin/embed-backfill?batch=abc", "").await;
    assert!(resp.status().is_client_error());

    // 掉队计数可读：把一条已有向量的行在存储层直改内容（不经 REST 写面、不重嵌），
    // 向量行仍挂旧内容哈希 → 再调端点：掉队扫描列出恰一行并重算它
    let stale_id = lt.store.get_all_vectors().await.unwrap().remove(0).0;
    lt.store
        .update_memory(
            &stale_id,
            &NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: Some("回填端点标题（存储层直改）".into()),
                body: "回填端点正文：存储层直改后的内容，与嵌入时的旧内容不同".into(),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            },
            "human:hjx",
            "edit",
        )
        .await
        .unwrap();
    let resp = post_json(&app, "/api/admin/embed-backfill", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["stale"], 1, "掉队扫描列出恰一行");
    assert_eq!(v["embedded"], 1, "掉队行被重算");
    assert_eq!(v["skipped"], 0, "无人抢先：不算跳过");
}

/// 强制重嵌的接口面：`force=true` 一步至多 `batch` 条并返回 `cursor`
/// （原样回传即续跑，到尾为 null），`segments_embedded` / `segment_errors` /
/// `stale` / `skipped` 诸键随响应透出；`cursor` 不与 `force` 搭配、或游标
/// 畸形 → 400。
#[tokio::test]
async fn embed_backfill_force_steps_with_cursor() {
    let dir = DataDir::new();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    for i in 0..3 {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(format!("强制重嵌端点标题{i}")),
            body: format!("强制重嵌端点正文编号 {i}，各不相同"),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    }
    // 记忆向量只来自回填——先补缺
    let resp = post_json(&app, "/api/admin/embed-backfill", "").await;
    let v = json_body(resp).await;
    assert_eq!(v["segments_embedded"], 0, "补缺响应带会话段两键");
    assert_eq!(v["segment_errors"], 0);

    // force + batch=2：第一步 2 条，游标落在第二条
    let resp = post_json(&app, "/api/admin/embed-backfill?force=true&batch=2", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["embedded"], 2);
    assert_eq!(v["segments_embedded"], 0);
    assert_eq!(v["stale"], 0, "force 一步不扫掉队：stale 恒 0");
    assert_eq!(v["skipped"], 0);
    let cursor = v["cursor"].as_str().unwrap().to_string();
    assert!(cursor.starts_with("m:"), "{cursor}");

    // 续跑一：1 条，游标仍推进
    let resp = post_json(
        &app,
        &format!("/api/admin/embed-backfill?force=true&batch=2&cursor={cursor}"),
        "",
    )
    .await;
    let v = json_body(resp).await;
    assert_eq!(v["embedded"], 1);
    assert_eq!(v["stale"], 0);
    assert_eq!(v["skipped"], 0);
    let next = v["cursor"].as_str().unwrap().to_string();
    assert!(next.starts_with("m:") && next != cursor, "{next}");

    // 续跑二：记忆取尽、会话段为空 → 0 条、cursor = null（全库完成）
    let resp = post_json(
        &app,
        &format!("/api/admin/embed-backfill?force=true&batch=2&cursor={next}"),
        "",
    )
    .await;
    let v = json_body(resp).await;
    assert_eq!(v["embedded"], 0);
    assert_eq!(v["stale"], 0);
    assert_eq!(v["skipped"], 0);
    assert_eq!(v["cursor"], serde_json::Value::Null);
    // 每行恰好两次：补缺 3 + 重嵌 3
    assert_eq!(server.received_requests().await.unwrap().len(), 6);

    // cursor 不与 force 搭配 → 400；畸形游标 → 400
    let resp = post_json(&app, "/api/admin/embed-backfill?cursor=m:1", "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = post_json(&app, "/api/admin/embed-backfill?force=true&cursor=x:1", "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// 回填进程内单飞的接口面：第一个请求被嵌入端点扣住期间，第二个非 `force` 的
/// `POST /api/admin/embed-backfill` 立即 409（`error` = `embed backfill already
/// running`）；`force=true` 的答 200、`busy == true`、`cursor` 原样回传；放行后
/// 第一个 200 且响应不多 `busy` 键，端点对那一行只收到一份嵌入请求；之后不再 busy。
#[tokio::test]
async fn embed_backfill_is_single_flight_over_rest() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    /// 扣住时长：够第二、第三个请求跑完 handler 即可——只有第一条请求被扣，
    /// 之后端点立刻回话
    const HOLD: Duration = Duration::from_secs(2);
    let dir = DataDir::new();
    let server = MockServer::start().await;
    // 端点：记请求数；只有第一条请求按 HOLD 扣住
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_stub = Arc::clone(&hits);
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(move |_req: &wiremock::Request| {
            let first = hits_for_stub.fetch_add(1, Ordering::SeqCst) == 0;
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({
                    "data": [{"index": 0, "embedding": [0.1, 0.2]}]
                }))
                .set_delay(if first { HOLD } else { Duration::ZERO })
        })
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("单飞回填端点标题".into()),
        body: "单飞回填端点正文：被扣住的那一行".into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();

    // 第一个请求：handler 走到端点、被扣住
    let first = post_json(&app, "/api/admin/embed-backfill", "");
    tokio::pin!(first);
    let deadline = Instant::now() + HOLD * 2;
    while hits.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < deadline,
            "仪器：第一个请求没在窗口内打到端点"
        );
        tokio::select! {
            biased;
            _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            out = &mut first => panic!("第一个请求在端点被扣住期间就返回了：{}", out.status()),
        }
    }

    // 第二个非 force 请求：立即 409
    let second = tokio::time::timeout(HOLD, post_json(&app, "/api/admin/embed-backfill", ""))
        .await
        .unwrap_or_else(|_| panic!("第二个请求没有立即返回"));
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let v = json_body(second).await;
    assert_eq!(v["error"], "embed backfill already running", "{v}");
    assert_eq!(v.as_object().unwrap().len(), 1, "只有 error 键：{v}");

    // force=true：200、busy、cursor 原样、步计数全 0
    let forced = tokio::time::timeout(
        HOLD,
        post_json(
            &app,
            "/api/admin/embed-backfill?force=true&cursor=m%3A01AAA",
            "",
        ),
    )
    .await
    .unwrap_or_else(|_| panic!("force 请求没有立即返回"));
    assert_eq!(forced.status(), StatusCode::OK);
    let v = json_body(forced).await;
    assert_eq!(v["busy"], true, "{v}");
    assert_eq!(v["cursor"], "m:01AAA", "游标原样回传：{v}");
    for key in [
        "embedded",
        "errors",
        "stale",
        "skipped",
        "segments_embedded",
        "segment_errors",
        "backoff",
    ] {
        assert_eq!(v[key], 0, "busy 的步计数全 0：{v}");
    }

    // 放行：第一个请求照常 200，响应带 backoff 键、不多 busy 键
    let first = tokio::time::timeout(HOLD * 2, &mut first)
        .await
        .unwrap_or_else(|_| panic!("第一个请求没能在扣住窗口内做完"));
    assert_eq!(first.status(), StatusCode::OK);
    let v = json_body(first).await;
    assert_eq!(v["embedded"], 1, "{v}");
    assert_eq!(v["backoff"], 0, "{v}");
    assert!(v.get("busy").is_none(), "不 busy 时响应形状不变：{v}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "那一行只有一份嵌入请求");

    // 锁随请求释放：之后不再 busy（非 force 与 force 两个响应都没有 busy 键）
    let resp = post_json(&app, "/api/admin/embed-backfill", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("busy").is_none(), "{v}");
    assert_eq!(v["embedded"], 0, "{v}");
    let resp = post_json(&app, "/api/admin/embed-backfill?force=true", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(
        v.get("busy").is_none(),
        "force 且不 busy：响应形状不变：{v}"
    );
    assert!(v["cursor"].is_string(), "force 一步照常回游标：{v}");
    assert_eq!(v["embedded"], 1, "强制重嵌那一步把这一行再嵌一次：{v}");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "回填一次 + 强制重嵌一次");
}

/// 手动回填先清账：毒行（桩答 400——内容被端点拒）失败一回、记账退避之后把桩修好，
/// 非 force 的 `POST /api/admin/embed-backfill` 是人的显式动作，先清退避账再跑——
/// `embedded >= 1`、`backoff == 0`（调度器那条路直接调引擎、照旧退避）。
#[tokio::test]
async fn embed_backfill_rest_round_clears_the_backoff_account() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = DataDir::new();
    let server = MockServer::start().await;
    let poison_on = Arc::new(AtomicBool::new(true));
    let poison_for_stub = Arc::clone(&poison_on);
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(move |req: &wiremock::Request| {
            let text = req
                .body_json::<serde_json::Value>()
                .expect("嵌入请求体是 JSON")["input"][0]
                .as_str()
                .expect("嵌入请求的 input[0] 是字符串")
                .to_string();
            if text.contains("被端点拒") && poison_for_stub.load(Ordering::SeqCst) {
                return ResponseTemplate::new(400).set_body_string(r#"{"error":"invalid input"}"#);
            }
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"index": 0, "embedding": [0.1, 0.2]}]
            }))
        })
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    for body in [
        "清账回填端点正文：被端点拒的那一行",
        "清账回填端点正文：正常的一行",
    ] {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("清账回填端点标题".into()),
            body: body.into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    }

    // 第一回：好行补上、毒行被端点拒（计 errors、记账退避）
    let resp = post_json(&app, "/api/admin/embed-backfill", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        (
            v["embedded"].as_u64(),
            v["errors"].as_u64(),
            v["backoff"].as_u64(),
            v["aborted"].as_bool()
        ),
        (Some(1), Some(1), Some(0), Some(false)),
        "{v}"
    );

    // 把桩修好再手动触发：先清账——毒行这一回就重试成功，不在退避里坐着
    poison_on.store(false, Ordering::SeqCst);
    let resp = post_json(&app, "/api/admin/embed-backfill", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["embedded"], 1, "毒行补上：{v}");
    assert_eq!(v["errors"], 0, "{v}");
    assert_eq!(v["backoff"], 0, "手动触发先清账：{v}");
    assert_eq!(lt.store.get_all_vectors().await.unwrap().len(), 2);
}

// ---- M2-10：POST /api/memories/upsert-by-source（watch 跨机同步的哑 upsert）----

/// 当前 epoch + 余量（保证新于测试运行时刻新建条目的 modified_at）。
fn fresh_mtime() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        + 100.0
}

/// 播种一条带 `file:` source 的 active 条目（模拟他机已推送）。
async fn upsert_seed(lt: &Lingtai, source: &str, body: &str) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("服务端标题".into()),
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec!["auto-memory".into()],
        sources: vec![source.into()],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn upsert_by_source_creates_then_updates_with_reembed() {
    let dir = DataDir::new();
    let server = MockServer::start().await;
    // add 路径嵌入：文本 = title + 空行 + body
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["文件标题\n\n第一版文件正文"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    // update 路径重嵌（覆盖同一向量行）
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["文件标题\n\n第二版文件正文"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.9, 0.1]}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));

    // 新 source → created=true + 条目字段逐项断言
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        r#"{"source":"file:memories/x.md","title":"文件标题","body":"第一版文件正文",
            "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":1763000000.0}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["created"], true, "新 source 应 created=true：{v}");
    let id = v["id"].as_str().unwrap().to_string();
    assert!(!id.is_empty());

    let m = lt.get(&id).await.unwrap().expect("条目应已落库");
    assert_eq!(m.type_, MemoryType::Episodic);
    assert_eq!(m.scope, "personal:hjx");
    assert_eq!(m.status, MemoryStatus::Active, "watch add 直接 active");
    assert_eq!(m.confidence, 0.6);
    assert_eq!(m.tags, vec!["auto-memory".to_string()]);
    assert!(m.sources.contains(&"file:memories/x.md".to_string()));
    assert_eq!(m.title.as_deref(), Some("文件标题"));
    assert_eq!(m.body, "第一版文件正文");
    // add 路径已嵌入（wiremock expect(1) + 向量行存在双重证明）
    let vecs = lt.store.get_all_vectors().await.unwrap();
    assert_eq!(vecs.len(), 1, "upsert 响应后向量行应已落库（内联嵌入）");
    assert_eq!(vecs[0].1, 2);
    assert_eq!(vecs[0].2, vec![0.1, 0.2]);

    // 同 source 改 body → update：created=false + id 不变 + modified_at 前进 + 重嵌
    // （mtime 必须新于条目 modified_at——R-M2-15 起服务端对陈旧 mtime 拒更新）
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"file:memories/x.md","title":"文件标题","body":"第二版文件正文",
                "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":{}}}"#,
            fresh_mtime()
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["created"], false, "同 source 再 POST 应走 update：{v}");
    assert_eq!(v["id"].as_str().unwrap(), id, "update 不得换 id");

    let m2 = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(m2.body, "第二版文件正文");
    assert!(m2.modified_at > m.modified_at, "modified_at 必须前进");
    // 版本链留痕：update 走门面（旧行快照），actor=watch
    let vs = lt.versions_of(&id).await.unwrap();
    assert_eq!(vs.len(), 1, "update 前的旧行应快照一条");
    assert_eq!(vs[0].1, "watch");
    // 向量被重嵌（覆盖同一行，值为新文本的嵌入）
    let vecs2 = lt.store.get_all_vectors().await.unwrap();
    assert_eq!(vecs2.len(), 1, "重嵌覆盖同一向量行，不得新增");
    assert_eq!(vecs2[0].2, vec![0.9, 0.1]);
    server.verify().await;
}

#[tokio::test]
async fn upsert_by_source_rejects_stale_push_when_entry_newer() {
    // R-M2-15 服务端 mtime 终审仲裁（终审 Important-2）：条目 modified_at 新于
    // 请求 mtime 且内容不同 → 拒更新（skipped_stale=true）——客户端列表窗口
    // （LIST_LIMIT 截断）之外的盲推不再覆盖服务端较新内容
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    let m = upsert_seed(&lt, "file:memories/stale.md", "服务端较新的正文").await;

    // mtime=1.0（远早于条目 modified_at）且 body 不同 → 陈旧推送
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        r#"{"source":"file:memories/stale.md","title":"旧标题","body":"离线机器的过时正文",
            "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":1.0}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], m.id.as_str());
    assert_eq!(v["created"], false);
    assert_eq!(v["skipped_stale"], true, "陈旧推送必须显式拒更新：{v}");

    let m2 = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(m2.body, "服务端较新的正文", "服务端 body 不得被旧内容覆盖");
    assert_eq!(m2.title.as_deref(), Some("服务端标题"), "title 同样不动");
    assert_eq!(m2.modified_at, m.modified_at, "拒更新不得 bump modified_at");
    assert_eq!(
        lt.versions_of(&m.id).await.unwrap().len(),
        0,
        "拒更新不得留版本快照"
    );
}

#[tokio::test]
async fn upsert_by_source_updates_when_push_fresher() {
    // 仲裁放行路：请求 mtime 新于条目 modified_at → 照常 update（既有行为不变）
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    let m = upsert_seed(&lt, "file:memories/fresh.md", "服务端过时正文").await;

    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"file:memories/fresh.md","title":"新标题","body":"本地较新的正文",
                "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":{}}}"#,
            fresh_mtime()
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], m.id.as_str());
    assert_eq!(v["created"], false);
    assert_eq!(v["skipped_stale"], false, "新鲜推送照常更新：{v}");

    let m2 = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(m2.body, "本地较新的正文", "新者（推送）胜出");
    assert_eq!(m2.title.as_deref(), Some("新标题"));
    assert!(m2.modified_at > m.modified_at, "正常更新 modified_at 前进");
    assert_eq!(
        lt.versions_of(&m.id).await.unwrap().len(),
        1,
        "update 留版本快照"
    );
}

#[tokio::test]
async fn upsert_by_source_same_body_is_noop_without_bump() {
    // 内容相同 → no-op（内容比对守门优先于时间仲裁：即便 mtime 更新，
    // 同内容也绝不产生假更新 / 不 bump modified_at / 不留版本）
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    let m = upsert_seed(&lt, "file:memories/same.md", "两侧一致正文").await;

    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"file:memories/same.md","title":"两侧一致正文","body":"两侧一致正文",
                "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":{}}}"#,
            fresh_mtime()
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], m.id.as_str());
    assert_eq!(v["created"], false);
    assert_eq!(v["skipped_stale"], false, "同内容是 no-op 而非拒更新：{v}");

    let m2 = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(m2.body, "两侧一致正文");
    assert_eq!(
        m2.title.as_deref(),
        Some("服务端标题"),
        "no-op 整体不动（title 亦然）"
    );
    assert_eq!(
        m2.modified_at, m.modified_at,
        "同内容不得 bump modified_at（防回环）"
    );
    assert_eq!(
        lt.versions_of(&m.id).await.unwrap().len(),
        0,
        "同内容不得留版本快照"
    );
}

#[tokio::test]
async fn upsert_by_source_update_preserves_absent_title_and_replaces_tags() {
    // T-B2（终审 Minor）：update 分支 title 缺省（或空串）保旧值——
    // 请求不带 title 不得把既有条目的 title 抹成 None；tags 为**整体替换**
    // 语义（非合并）：请求给什么就是什么，缺省为空数组
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    let m = upsert_seed(&lt, "file:memories/title.md", "第一版正文").await;
    assert_eq!(m.title.as_deref(), Some("服务端标题"));

    // 不带 title 字段（缺省 None）→ 保旧 title
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"file:memories/title.md","body":"第二版正文（title 缺省）",
                "type":"episodic","scope":"personal:hjx","tags":["manual"],"mtime":{}}}"#,
            fresh_mtime()
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["created"], false);

    let m2 = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(m2.body, "第二版正文（title 缺省）");
    assert_eq!(
        m2.title.as_deref(),
        Some("服务端标题"),
        "title 缺省必须保旧值，不得抹空"
    );
    assert_eq!(
        m2.tags,
        vec!["manual".to_string()],
        "tags 整体替换（非合并）"
    );

    // 显式空串 title 同样保旧（空 title 无信息量，与缺省同权）
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"file:memories/title.md","title":"","body":"第三版正文（title 空串）",
                "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":{}}}"#,
            fresh_mtime()
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let m3 = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(
        m3.title.as_deref(),
        Some("服务端标题"),
        "空串 title 同样保旧值"
    );
    assert_eq!(m3.tags, vec!["auto-memory".to_string()], "tags 再整替回来");

    // 对照：带非空 title → 正常换新
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"file:memories/title.md","title":"文件新标题","body":"第四版正文（title 换新）",
                "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":{}}}"#,
            fresh_mtime()
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let m4 = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(m4.title.as_deref(), Some("文件新标题"));
}

#[tokio::test]
async fn upsert_by_source_bad_payload_is_4xx_and_embed_failure_not_fatal() {
    let dir = DataDir::new();
    // embeddings 500 → upsert 仍成功（嵌入失败仅 warn，不阻断响应）
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));

    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        r#"{"source":"file:memories/y.md","title":"t","body":"嵌入失败不阻断的正文",
            "type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":1.0}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "嵌入失败不得阻断 upsert 响应"
    );
    assert_eq!(json_body(resp).await["created"], true);
    assert!(
        lt.store.get_all_vectors().await.unwrap().is_empty(),
        "失败路无向量行"
    );

    // 坏 type / 空 body → 400（handler 校验映射）；缺 source → 422
    // （必填字段缺失是 axum 提取器的反序列化失败，仓库既有 4xx 惯例）
    for (body, expect) in [
        (
            r#"{"source":"s","title":"t","body":"正文","type":"bogus","scope":"personal:hjx","mtime":1.0}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"source":"s","title":"t","body":"  ","type":"episodic","scope":"personal:hjx","mtime":1.0}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"title":"t","body":"缺 source 的正文","type":"episodic","scope":"personal:hjx","mtime":1.0}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let resp = post_json(&app, "/api/memories/upsert-by-source", body).await;
        assert_eq!(resp.status(), expect, "body: {body}");
    }
}

/// 判存探测与重嵌都不触 recency；配了 embedder 时重嵌的两臂（新建 / 更新）照常
/// 打嵌入端点，但行上 `last_accessed_at` 仍为空（重嵌是维护性读）——内容相同与
/// stale 跳过两臂不重嵌、也不触。
#[tokio::test]
async fn upsert_by_source_reembed_does_not_touch_recency() {
    let dir = DataDir::new();
    let server = MockServer::start().await;
    // 只有重嵌的两臂会打嵌入端点：更新臂一次、新建臂一次
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .expect(2)
        .mount(&server)
        .await;
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    let m = upsert_seed(&lt, "file:memories/arms.md", "服务端正文").await;
    assert_eq!(
        last_accessed(&lt, &m.id).await,
        None,
        "夹具自证：播种不经读面"
    );

    // 内容相同 no-op：不重嵌、不触
    let v = push_upsert(&app, "file:memories/arms.md", "服务端正文", fresh_mtime()).await;
    assert_eq!(
        (v["created"].as_bool(), v["skipped_stale"].as_bool()),
        (Some(false), Some(false)),
        "{v}"
    );
    assert_eq!(last_accessed(&lt, &m.id).await, None, "no-op 臂不触");

    // stale 跳过：不重嵌、不触
    let v = push_upsert(&app, "file:memories/arms.md", "过时的推送正文", 1000.0).await;
    assert_eq!(v["skipped_stale"], true, "{v}");
    assert_eq!(last_accessed(&lt, &m.id).await, None, "stale 跳过臂不触");

    // 更新臂：落库后重嵌（静默读，不触）
    let v = push_upsert(
        &app,
        "file:memories/arms.md",
        "第二版文件正文",
        fresh_mtime(),
    )
    .await;
    assert_eq!(
        (v["created"].as_bool(), v["skipped_stale"].as_bool()),
        (Some(false), Some(false)),
        "{v}"
    );
    assert_eq!(
        last_accessed(&lt, &m.id).await,
        None,
        "更新臂重嵌走静默读，不触该行 last_accessed_at"
    );

    // 新建臂同理：新行一落库不带访问时刻
    let v = push_upsert(
        &app,
        "file:memories/arms-new.md",
        "另一份文件正文",
        fresh_mtime(),
    )
    .await;
    assert_eq!(v["created"], true, "{v}");
    assert_eq!(
        last_accessed(&lt, v["id"].as_str().unwrap()).await,
        None,
        "新建臂重嵌走静默读——新行不带访问时刻"
    );

    // 对照：没配 embedder 的部署里重嵌空转——更新臂同样不触
    let dir2 = DataDir::new();
    let (lt2, app2) = state_with_embedder(dir2.path(), None);
    let m2 = upsert_seed(&lt2, "file:memories/arms.md", "服务端正文").await;
    let v = push_upsert(
        &app2,
        "file:memories/arms.md",
        "第二版文件正文",
        fresh_mtime(),
    )
    .await;
    assert_eq!(v["created"], false, "{v}");
    assert_eq!(
        last_accessed(&lt2, &m2.id).await,
        None,
        "没配 embedder：更新臂不重嵌，也不触 last_accessed_at"
    );
    server.verify().await;
}

/// 回滚后重嵌（规格 2026-12-22-rollback-reembed §四）：save → PATCH 之后回滚到
/// 改动前的快照——嵌入端点的末次入参是回退后的正文、库内向量换成它的；纯状态回退
/// 不打嵌入端点、向量不变（store 带回前像，title / body 没变就省掉这一次调用）；端点
/// 500 时回滚仍 200（失败只告警），向量留在回退前的。
#[tokio::test]
async fn rollback_reembeds_over_rest() {
    /// 「按正文算向量」并按调用顺序记下每次入参的嵌入端点（失败臂也记）；
    /// `fail` 置真时回 500。
    #[derive(Clone, Default)]
    struct RecordingEmbeddings {
        inputs: Arc<std::sync::Mutex<Vec<String>>>,
        fail: Arc<std::sync::atomic::AtomicBool>,
    }
    impl wiremock::Respond for RecordingEmbeddings {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let text = request
                .body_json::<serde_json::Value>()
                .expect("嵌入请求体是 JSON")["input"][0]
                .as_str()
                .expect("嵌入请求的 input[0] 是字符串")
                .to_string();
            self.inputs.lock().unwrap().push(text.clone());
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return ResponseTemplate::new(500);
            }
            // 二维向量 = 字节和 / 字符数各取模后落在 0.25–0.75 之间（三版正文两两不同）
            let sum: u32 = text.bytes().map(u32::from).sum();
            let n = text.chars().count() as u32;
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"index": 0, "embedding": [
                    0.25 + (sum % 128) as f32 / 255.0,
                    0.25 + (n % 128) as f32 / 255.0,
                ]}]
            }))
        }
    }
    impl RecordingEmbeddings {
        fn inputs(&self) -> Vec<String> {
            self.inputs.lock().unwrap().clone()
        }
        fn clear(&self) {
            self.inputs.lock().unwrap().clear();
        }
    }
    async fn vector_of(lt: &Lingtai, id: &str) -> Vec<f32> {
        lt.store
            .get_all_vectors()
            .await
            .unwrap()
            .into_iter()
            .find(|(v_id, _, _)| v_id == id)
            .map(|(_, _, v)| v)
            .unwrap_or_default()
    }
    /// 回滚到版本链上最新一条快照（= 改动前那一刻的状态）。
    async fn rollback_to_latest(
        app: &axum::Router,
        id: &str,
        actor: Option<&str>,
    ) -> axum::response::Response {
        let vs = versions_of(app, id).await;
        let target = vs.as_array().unwrap().last().unwrap()["version_no"]
            .as_i64()
            .unwrap();
        req_json(
            app,
            "POST",
            &format!("/api/memories/{id}/rollback/{target}"),
            "",
            actor,
        )
        .await
    }

    let server = MockServer::start().await;
    let emb = RecordingEmbeddings::default();
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(emb.clone())
        .mount(&server)
        .await;
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), Some(embedder_for(&server.uri())));
    let id = add_memory_id(&app, r#"{"type":"episodic","body":"第一版正文内容"}"#).await;
    assert_eq!(
        emb.inputs(),
        ["第一版正文内容"],
        "夹具前提：save 落库后内联重嵌"
    );
    let first = vector_of(&lt, &id).await;
    // 这份夹具不自动审（没注入自动审策略）：save 落 pending，先显式批准
    // （v1 = 建行时的待审快照）
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具前提：批准成功");

    // PATCH 改正文 → 重嵌（既有行为，夹具前提）
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"第二版正文内容"}"#,
        Some("human:editor"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        emb.inputs(),
        ["第一版正文内容", "第二版正文内容"],
        "夹具前提：PATCH 改了正文就重嵌"
    );
    let patched = vector_of(&lt, &id).await;
    assert_ne!(patched, first, "夹具前提：两版正文的向量不同");
    assert_eq!(
        versions_of(&app, &id).await.as_array().unwrap().len(),
        2,
        "夹具前提：建行待审快照 v1 + 改动前快照 v2"
    );

    // 回滚到改动前的快照：末次入参是回退后的正文、库内向量换回第一版的
    let resp = rollback_to_latest(&app, &id, Some("human:reviewer")).await;
    assert_eq!(resp.status(), StatusCode::OK, "回滚成功");
    assert_eq!(json_body(resp).await["body"], "第一版正文内容");
    assert_eq!(
        emb.inputs().last(),
        Some(&"第一版正文内容".to_string()),
        "回滚后重嵌的入参是回退后的正文"
    );
    assert_eq!(vector_of(&lt, &id).await, first, "库内向量换回第一版的");

    // 纯状态回退（归档 → 回滚到归档前的快照）：title / body 没变——嵌入端点零调用，向量不变
    req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"archived"}"#,
        None,
    )
    .await;
    emb.clear();
    let resp = rollback_to_latest(&app, &id, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["status"], "active", "归档行已恢复");
    assert!(
        emb.inputs().is_empty(),
        "纯状态回退不打嵌入端点（实得 {:?}）",
        emb.inputs()
    );
    assert_eq!(vector_of(&lt, &id).await, first, "纯状态回退：向量不变");

    // 端点 500：PATCH 与回滚都不因嵌入失败而失败，向量留在库里现有的那一条
    emb.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"第三版正文内容"}"#,
        Some("human:editor"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "PATCH 不因嵌入失败而失败");
    emb.clear();
    let resp = rollback_to_latest(&app, &id, Some("human:reviewer")).await;
    assert_eq!(resp.status(), StatusCode::OK, "回滚不因嵌入失败而失败");
    assert_eq!(json_body(resp).await["body"], "第一版正文内容");
    assert_eq!(
        emb.inputs().last(),
        Some(&"第一版正文内容".to_string()),
        "失败臂确实打了嵌入端点"
    );
    assert_eq!(vector_of(&lt, &id).await, first, "嵌入失败：向量不动");
    server.verify().await;
}

/// upsert-by-source 的最小请求体（scope 同 upsert_seed），返回应答 JSON。
async fn push_upsert(
    app: &axum::Router,
    source: &str,
    body: &str,
    mtime: f64,
) -> serde_json::Value {
    let resp = post_json(
        app,
        "/api/memories/upsert-by-source",
        &format!(
            r#"{{"source":"{source}","title":"服务端标题","body":"{body}","type":"episodic","scope":"personal:hjx","tags":["auto-memory"],"mtime":{mtime}}}"#
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    json_body(resp).await
}

/// 行的最近访问时刻（静默读，自身不触 recency）。
async fn last_accessed(lt: &Lingtai, id: &str) -> Option<String> {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .expect("条目在场")
        .last_accessed_at
}

/// T-C3 残留断言：连续提交 + 索引读（原泄漏复现形态——tantivy 池线程异步
/// 收尾把 TempDir 的一次性清理挤掉）后，DataDir 守卫 drop 应把数据目录
/// （lingtai.db + index/ + WAL 边车）整体清干净，不往 TMPDIR 漏目录。
#[tokio::test]
async fn data_dir_guard_cleans_up_after_tantivy_pools() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    for i in 0..8 {
        let resp = post_json(
            &app,
            "/api/memories",
            &format!(r#"{{"type":"episodic","title":"第{i}条","body":"清理断言内容 {i}"}}"#),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
    }
    let resp = get(&app, "/api/index?scope=personal:hjx&max_lines=5").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = get(&app, "/api/search?q=%E6%B8%85%E7%90%86").await; // q=清理
    assert_eq!(resp.status(), StatusCode::OK);

    let p = dir.path().to_path_buf();
    assert!(p.join("lingtai.db").exists(), "前置：数据目录在位");
    drop(app);
    drop(dir);
    assert!(
        !p.exists(),
        "DataDir drop 后数据目录应整体清除（含 index/ 与边车）"
    );
}

/// T-C4（T6-M1 TOCTOU 收口）：archived 守卫下沉 store 层单事务条件更新后，
/// REST/UI 的 get→act 竞态写被原子拒绝——archived 行不被过期合并值复活，
/// 422（守卫拒）/404（缺 id）语义一致；稳态下编辑已归档条目（status 原样
/// 携带）不受影响。
#[tokio::test]
async fn patch_and_status_guard_archived_atomically() {
    let dir = DataDir::new();
    // 需要 lt 与 app 同源（竞态复现要在门面层用过期合并值直写）
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    let app = build_router(AppState {
        system_config: Default::default(),
        lt: lt.clone(),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });

    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"episodic","body":"archived 守卫正文"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let id = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 竞态本体：handler 的 get（active 旧行）→ 并发归档 → 过期合并值写回。
    // store 层条件更新必须原子拒绝，行保持 archived 且版本链不为被拒写 +1
    let old = lt.get(&id).await.unwrap().unwrap();
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"archived"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let merged = NewMemory {
        type_: old.type_.clone(),
        scope: old.scope.clone(),
        title: old.title.clone(),
        body: "竞态试图写入的新正文".into(),
        confidence: old.confidence,
        status: old.status.clone(), // 过期：get 时还是 pending
        tags: old.tags.clone(),
        sources: old.sources.clone(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let versions_before = lt.versions_of(&id).await.unwrap().len();
    let err = lt
        .update(&id, &merged, "human:hjx", "edit via PATCH")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("archived"),
        "过期合并写应被拒（得 {err}）"
    );
    let after = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(after.status, MemoryStatus::Archived, "归档行不得被复活");
    assert_eq!(after.body, "archived 守卫正文", "被拒写不得改动正文");
    assert_eq!(
        lt.versions_of(&id).await.unwrap().len(),
        versions_before,
        "被拒写的版本快照随事务回滚"
    );

    // REST 语义一致：archived→active 状态翻转 422（body 带 error 与提示）
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let err_body = json_body(resp).await;
    assert!(err_body["error"].as_str().unwrap().contains("rollback"));

    // 稳态：PATCH 编辑已归档条目（fresh get，status 原样携带）照常 200
    let resp = req_json(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        r#"{"body":"归档后的合法内容编辑"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        lt.get(&id).await.unwrap().unwrap().status,
        MemoryStatus::Archived,
        "编辑不得顺带改状态"
    );

    // 缺 id 语义保持：PATCH 与 status 一致 404
    let resp = req_json(
        &app,
        "PATCH",
        "/api/memories/01aaaaaaaaaaaaaaaaaaaaaaaa",
        r#"{"body":"x"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = req_json(
        &app,
        "POST",
        "/api/memories/01aaaaaaaaaaaaaaaaaaaaaaaa/status",
        r#"{"status":"active"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// ---- M7-T2：GET /api/stats + UI /stats（只读统计面，零 JS） ----

/// 统计端点全形状：混合数据的计数与分布、dream 段从 events 回放
/// （R-M7-3：最新 payload；未落事件的级 null）、events_tail 截 20（最新
/// 在前、每项只 kind/actor/at 三键）。
#[tokio::test]
async fn stats_endpoint_counts_dream_replay_and_tail() {
    let dir = DataDir::new();
    // dims=2：向量行便宜落（state_with_embedder(None) 不挂嵌入器）
    let (lt, app) = state_with_embedder(dir.path(), None);

    // 混合记忆：六条跨五型四态（REST add 落 pending，其余走门面直种）
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"episodic","body":"统计演示甲"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let pending_id = json_body(resp).await["id"].as_str().unwrap().to_string();

    let mem = |type_: MemoryType, status: MemoryStatus, body: &str| NewMemory {
        type_,
        scope: "personal:hjx".into(),
        title: None,
        body: body.into(),
        confidence: 0.6,
        status,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let a = lt
        .add(mem(
            MemoryType::Episodic,
            MemoryStatus::Active,
            "统计演示乙",
        ))
        .await
        .unwrap();
    let _s = lt
        .add(mem(
            MemoryType::Semantic,
            MemoryStatus::Active,
            "统计演示丙：semantic 正文超过十个字符",
        ))
        .await
        .unwrap();
    let p = lt
        .add(mem(
            MemoryType::Procedural,
            MemoryStatus::Active,
            "统计演示丁：procedural 正文超过十个字符",
        ))
        .await
        .unwrap();
    lt.set_status(&p.id, MemoryStatus::Conflict, "dream", "audit: 统计", None)
        .await
        .unwrap();
    let f = lt
        .add(mem(
            MemoryType::Feedback,
            MemoryStatus::Active,
            "统计演示戊",
        ))
        .await
        .unwrap();
    lt.set_status(&f.id, MemoryStatus::Archived, "human:t", "ui: 归档", None)
        .await
        .unwrap();
    let _u = lt
        .add(mem(MemoryType::User, MemoryStatus::Active, "统计演示己"))
        .await
        .unwrap();

    // transcripts：两会话各一行（同会话重传 upsert 去重）
    let transcript_body = |session: &str, content: &str| {
        format!(
            r#"{{"kind":"transcript","payload":{{"machine":"mac-1","project":"lingtai",
                "session_id":"{session}","agent":"claude","content":"{content}"}}}}"#
        )
    };
    for (sess, content) in [
        ("st-1", "第一次全量"),
        ("st-2", "另一会话"),
        ("st-1", "第二次全量"),
    ] {
        let resp = post_json(&app, "/api/capture", &transcript_body(sess, content)).await;
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    }

    // 向量行 ×2
    lt.store
        .upsert_vector(&pending_id, 2, &[0.1, 0.2])
        .await
        .unwrap();
    lt.store.upsert_vector(&a.id, 2, &[0.3, 0.4]).await.unwrap();

    // dream 事件回放语料：encode 两条（最新生效）、decay 与 quality 各
    // 一条（退役后的存量事件，证明退役键不回放）、其余三级无
    let dream_ev = |kind: &str, payload: serde_json::Value| NewEvent {
        kind: kind.into(),
        actor: "dream".into(),
        payload,
    };
    lt.store
        .append_event(&dream_ev(
            lingtai_dream::EVENT_DREAM_ENCODE,
            serde_json::json!({"memories_created": 1}),
        ))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    lt.store
        .append_event(&dream_ev(
            lingtai_dream::EVENT_DREAM_ENCODE,
            serde_json::json!({"memories_created": 2, "transcripts_scanned": 1}),
        ))
        .await
        .unwrap();
    lt.store
        .append_event(&dream_ev(
            lingtai_dream::EVENT_DREAM_DECAY,
            serde_json::json!({"soft_decayed": 1, "hard_proposed": 0, "skipped_floor": 2}),
        ))
        .await
        .unwrap();
    lt.store
        .append_event(&dream_ev(
            lingtai_dream::EVENT_DREAM_QUALITY,
            serde_json::json!({"sampled": 1}),
        ))
        .await
        .unwrap();
    lt.store
        .append_event(&dream_ev(
            lingtai_dream::EVENT_DREAM_AUDIT,
            serde_json::json!({"checked": 20, "superseded": 1, "coexist": 0, "unverifiable": 0}),
        ))
        .await
        .unwrap();

    // 自动批质量两键语料（additive auto_review 段）：reason 前缀
    // `auto:confidence` 才计入（dream 管道的 `auto: encode` 等不混入）；
    // 01AUTO 被矛盾打开，01AUTO2 无任何后续信号（早于 probes
    // ——不抢 events_tail 头部）
    lt.store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "auto".into(),
            payload: serde_json::json!({
                "memory_id": "01AUTO",
                "reason": "auto:confidence>=0.8",
                "confidence": 0.9,
            }),
        })
        .await
        .unwrap();
    lt.store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "auto".into(),
            payload: serde_json::json!({
                "memory_id": "01AUTO2",
                "reason": "auto:confidence>=0.8",
                "confidence": 0.85,
            }),
        })
        .await
        .unwrap();
    lt.store
        .append_event(&NewEvent {
            kind: "conflicts.opened".into(),
            actor: "dream".into(),
            payload: serde_json::json!({
                "conflict_id": "c1", "left": "01AUTO", "right": null, "kind": "new_suspect"
            }),
        })
        .await
        .unwrap();
    // 失效摘要语料（additive invalidation 段，M101 A5-4/C4）：dream 三落款
    // 前缀各一 + 非 dream actor 同前缀不混入 + veto 否决恢复一
    lt.store
        .append_event(&NewEvent {
            kind: "memories.invalidated".into(),
            actor: "dream".into(),
            payload: serde_json::json!({
                "memory_id": "01DECAY",
                "reason": "decay candidate: 90d unaccessed, confidence <0.2",
            }),
        })
        .await
        .unwrap();
    lt.store
        .append_event(&NewEvent {
            kind: "memories.invalidated".into(),
            actor: "dream".into(),
            payload: serde_json::json!({
                "memory_id": "01FB2",
                "reason": "feedback quarantine: 2 rejected by 2 actors (window 7d)",
            }),
        })
        .await
        .unwrap();
    lt.store
        .append_event(&NewEvent {
            kind: "memories.invalidated".into(),
            actor: "dream".into(),
            payload: serde_json::json!({
                "memory_id": "01AUDIT2", "reason": "audit: unverifiable",
            }),
        })
        .await
        .unwrap();
    lt.store
        .append_event(&NewEvent {
            kind: "memories.invalidated".into(),
            actor: "human:hjx".into(),
            payload: serde_json::json!({
                "memory_id": "01HUMAN", "reason": "decay candidate: 人工不计",
            }),
        })
        .await
        .unwrap();
    lt.store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "human:hjx".into(),
            payload: serde_json::json!({
                "memory_id": "01FB", "reason": "veto:decay", "confidence": null,
            }),
        })
        .await
        .unwrap();

    // events_tail 截断语料：25 条探针事件（晚于全部 dream 事件）
    for i in 0..25 {
        lt.store
            .append_event(&NewEvent {
                kind: format!("probe:{i:02}"),
                actor: "probe".into(),
                payload: serde_json::json!({"i": i}),
            })
            .await
            .unwrap();
    }

    let resp = get(&app, "/api/stats").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-lingtai-storage")
            .and_then(|v| v.to_str().ok()),
        Some("sqlite"),
        "统计端点属 /api/*，带头（M4-B3）"
    );
    let v = json_body(resp).await;
    assert_eq!(v["memories"]["total"], 6);
    assert_eq!(
        v["memories"]["by_type"],
        serde_json::json!({"episodic": 2, "feedback": 1, "procedural": 1, "semantic": 1, "user": 1})
    );
    assert_eq!(
        v["memories"]["by_status"],
        serde_json::json!({"active": 3, "archived": 1, "conflict": 1, "pending": 1})
    );
    assert_eq!(v["transcripts"], 2);
    assert_eq!(v["vectors"], 2);
    // dream 段：最新 payload 生效；未落事件的级 null
    assert_eq!(
        v["dream"]["encode"],
        serde_json::json!({"memories_created": 2, "transcripts_scanned": 1})
    );
    // decay 已退役：存量事件仍在表里，但不再回放——恒 null
    assert!(
        v["dream"]["decay"].is_null(),
        "退役键不得回放存量事件：{}",
        v["dream"]["decay"]
    );
    assert!(v["dream"]["quality"].is_null());
    // audit 已退役：存量事件仍在表里，同样不再回放
    assert!(
        v["dream"]["audit"].is_null(),
        "退役键不得回放存量事件：{}",
        v["dream"]["audit"]
    );
    assert!(v["dream"]["upgrade"].is_null());
    assert!(v["dream"]["merge"].is_null());
    // events_tail：截 20、最新在前、每项只 kind/actor/at 三键
    let tail = v["events_tail"].as_array().unwrap();
    assert_eq!(tail.len(), 20, "events_tail 截 20");
    assert_eq!(tail[0]["kind"], "probe:24", "最新在前");
    assert_eq!(tail[0]["actor"], "probe");
    assert!(tail[0]["at"].as_str().is_some());
    for e in tail {
        assert_eq!(
            e.as_object().unwrap().len(),
            3,
            "events_tail 每项只 kind/actor/at 三键"
        );
    }
    // auto_review 两键（additive 段）：扫描窗内用户面自动批 2（reason
    // auto:confidence 前缀；dream 的 auto: encode 不混入）；01AUTO 被矛盾
    // 打开，01AUTO2 无后续信号
    assert_eq!(
        v["auto_review"],
        serde_json::json!({
            "auto_approved": 2,
            "conflict_opened_after": 1,
        })
    );
    // invalidation 段（additive，M101 A5-4/C4）：dream 三落款分列各 1
    // （人工 actor 同前缀不混入）；vetoed = approved veto: 前缀 1；
    // conflict_open = 现成 by_status.conflict = 1
    assert_eq!(
        v["invalidation"],
        serde_json::json!({
            "auto_invalidated": 3,
            "by_decay": 1,
            "by_feedback": 1,
            "by_audit": 1,
            "vetoed": 1,
            "conflict_open": 1,
        })
    );
}
/// （M21 冻结面）`dream.link` 事件进事件流但不进 stats 聚合：/api/stats
/// 的 dream 段恒六键（encode/audit/upgrade/merge/decay/quality——
/// audit / decay / quality 已退役、恒 null）——link 报告经
/// events_tail/事件查询面可见，stats 面零触碰（R-M21-4 冻结铁则）。
#[tokio::test]
async fn stats_dream_section_stays_six_keys_with_link_events() {
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);

    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: None,
        body: "冻结面演示正文".into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    lt.store
        .append_event(&NewEvent {
            kind: lingtai_dream::EVENT_DREAM_LINK.into(),
            actor: "dream".into(),
            payload: serde_json::json!({
                "owner": "hjx", "candidates": 2, "confirmed": 1,
                "rejected": 0, "rule_fallback": 1,
            }),
        })
        .await
        .unwrap();

    let resp = get(&app, "/api/stats").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let dream = v["dream"].as_object().unwrap();
    assert_eq!(dream.len(), 6, "dream 段恒六键（M21 link 不进 stats 聚合）");
    assert!(
        dream.keys().all(
            |k| ["encode", "audit", "upgrade", "merge", "decay", "quality"].contains(&k.as_str())
        ),
        "键集冻结：{dream:?}"
    );
    assert!(dream.get("link").is_none(), "link 键不得出现");
    // 事件流面可见（additive）：dream.link 进 events_tail
    let tail = v["events_tail"].as_array().unwrap();
    assert!(
        tail.iter()
            .any(|e| e["kind"] == lingtai_dream::EVENT_DREAM_LINK),
        "dream.link 事件经 events_tail 可查"
    );
}

// ---- M11 Task A：scope 尾星前缀检索 + explain 可解释（REST 面） ----

/// 播种跨 scope 语料（全命中锚点「explain锚」）。
async fn seed_m11_corpus(lt: &Arc<Lingtai>) {
    for (i, sc) in ["team:eng", "team:eng:be", "team:ops", "personal:hjx"]
        .into_iter()
        .enumerate()
    {
        lt.add(NewMemory {
            type_: MemoryType::Semantic,
            scope: sc.to_string(),
            title: Some(format!("前缀标题{i}")),
            body: format!("explain锚 前缀正文编号{i}，内容互异"),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    }
}

/// `?scope=team:eng*` 命中子树（team:eng + team:eng:be，兄弟不命中）；
/// 纯星 400（search 与 list 两端点同语义）。
#[tokio::test]
async fn api_search_scope_prefix_and_pure_star_400() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m11_corpus(&st.lt).await;
    let app = build_router(st);

    let resp = get(&app, "/api/search?q=explain%E9%94%9A&scope=team%3Aeng%2A").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    let scopes: Vec<&str> = hits.iter().map(|h| h["scope"].as_str().unwrap()).collect();
    assert!(scopes.contains(&"team:eng"));
    assert!(scopes.contains(&"team:eng:be"));
    assert!(!scopes.contains(&"team:ops"));

    // 纯星：search 400
    let resp = get(&app, "/api/search?q=x&scope=%2A").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    // 纯星：list 400
    let resp = get(&app, "/api/memories?scope=%2A").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // list 前缀：SQL 面同语义（无鉴权模式全可见）
    let resp = get(&app, "/api/memories?scope=team%3Aeng%2A").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let arr = body.as_array().unwrap();
    assert_eq!(arr.len(), 2, "{arr:?}");
}

// ---- M62 Task 2（R-M62-1/2/3）：/api/search type/scope 多值解析 + 多段 ACL ----

/// M62 多值语料播种（type 面）：3 条异 type 记忆（episodic/semantic/
/// procedural），正文同含锚点「多值类型锚」。
async fn seed_m62_types(lt: &Arc<Lingtai>) {
    for (i, t) in [
        MemoryType::Episodic,
        MemoryType::Semantic,
        MemoryType::Procedural,
    ]
    .into_iter()
    .enumerate()
    {
        lt.add(NewMemory {
            type_: t,
            scope: "personal:hjx".to_string(),
            title: Some(format!("多值类型标题{i}")),
            body: format!("多值类型锚 正文编号{i}，内容互异"),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    }
}

/// M62（R-M62-1/2）：type 多值——`?type=episodic,semantic` 命中 = 两单值
/// 命中之并（字段内 OR，跨字段 AND 不变）；单值旧形态零漂移锚同测。
#[tokio::test]
async fn search_type_multi_value_returns_union() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m62_types(&st.lt).await;
    let app = build_router(st);

    // 多值：episodic ∪ semantic → 2（procedural 不混入）
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BC%E7%B1%BB%E5%9E%8B%E9%94%9A&type=episodic%2Csemantic",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    let mut types: Vec<&str> = hits.iter().map(|h| h["type"].as_str().unwrap()).collect();
    types.sort_unstable();
    assert_eq!(types, vec!["episodic", "semantic"], "{hits:?}");

    // 单值旧形态锚：episodic → 1（零漂移）
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BC%E7%B1%BB%E5%9E%8B%E9%94%9A&type=episodic",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["type"], "episodic");

    // 段间空白容忍（trim 口径）：“episodic , semantic” 同 2
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BC%E7%B1%BB%E5%9E%8B%E9%94%9A&type=episodic%20%2C%20semantic",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 2);
}

/// M62：type 任一段非法 → 400（沿现 type 错误语义——`from_str` Invalid
/// 上抛；非法段在前在后同判，不因首段合法短路）。
#[tokio::test]
async fn search_type_multi_value_invalid_segment_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let resp = get(&app, "/api/search?q=x&type=episodic%2Cbogus").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("unknown memory type"),
        "错误文案沿现语义：{v}"
    );
    // 非法段在前同 400
    let resp = get(&app, "/api/search?q=x&type=bogus%2Cepisodic").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// M62 多值语料播种（scope 面）：4 条跨 scope 记忆——team:a / team:b:c /
/// project:x / personal:hjx，正文同含锚点「多值scope锚」。
async fn seed_m62_scopes(lt: &Arc<Lingtai>) {
    for (i, sc) in ["team:a", "team:b:c", "project:x", "personal:hjx"]
        .into_iter()
        .enumerate()
    {
        lt.add(NewMemory {
            type_: MemoryType::Semantic,
            scope: sc.to_string(),
            title: Some(format!("多值scope标题{i}")),
            body: format!("多值scope锚 正文编号{i}，内容互异"),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    }
}

/// M62（R-M62-2）：scope 多段——段级星语法沿用（尾星前缀递归/纯星 400），
/// 段间 OR：混合 `team:a,org:*` 命中 = 精确段 ∪ 前缀段；单段零漂移锚
/// 同测（M11 前缀语义不回归）。
#[tokio::test]
async fn search_scope_multi_value_mixed_star_segments() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m62_scopes(&st.lt).await;
    let app = build_router(st);

    // 混合星段：team:a（精确）∪ project:*（前缀）→ {team:a, project:x}
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BCscope%E9%94%9A&scope=team%3Aa%2Cproject%3A*",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    let mut scopes: Vec<&str> = hits.iter().map(|h| h["scope"].as_str().unwrap()).collect();
    scopes.sort_unstable();
    assert_eq!(scopes, vec!["project:x", "team:a"], "{hits:?}");

    // 双精确段并集：team:a,team:b:c → 2
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BCscope%E9%94%9A&scope=team%3Aa%2Cteam%3Ab%3Ac",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 2);

    // 单段尾星锚（M11 语义不回归）：team:* → {team:a, team:b:c}
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BCscope%E9%94%9A&scope=team%3A*",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    let scopes: Vec<&str> = hits.iter().map(|h| h["scope"].as_str().unwrap()).collect();
    assert!(scopes.contains(&"team:a") && scopes.contains(&"team:b:c"));

    // 多段中的纯星段 → 400（段级语法沿用，任一段纯星即拒）
    let resp = get(&app, "/api/search?q=x&scope=team%3Aa%2C*").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// M62（R-M62-1 严格式）：空段 400——中段空（`a,,b`）/ 首逗号 / 尾逗号 /
/// 纯空白段（trim 口径）一律拒绝；type 与 scope 两参数同守卫（沿 R-FU-2
/// 空参数口径：拼错立即暴露而非静默忽略）。
#[tokio::test]
async fn search_multi_value_empty_segment_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    for uri in [
        // type：中段空 / 首段纯空白
        "/api/search?q=x&type=episodic%2C%2Csemantic",
        "/api/search?q=x&type=%20%2Cepisodic",
        // scope：尾逗号 / 首逗号 / 尾段纯空白
        "/api/search?q=x&scope=team%3Aa%2C",
        "/api/search?q=x&scope=%2Cteam%3Aa",
        "/api/search?q=x&scope=team%3Aa%2C%20",
    ] {
        let resp = get(&app, uri).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{uri}");
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().unwrap().contains("empty segments"),
            "{uri} 错误文案直指空段：{v}"
        );
    }
}

/// M62（终审 minor-①）：多值段数上限钳制——type 65 段（每段均合法
/// episodic）→ 400 且错误文案言明上限 64；段全合法故锁定的是段数守卫
/// 而非段语法守卫（无钳制时本应 200）。
#[tokio::test]
async fn search_multi_value_segment_count_over_limit_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 65 段合法 type 值（逗号 URL 编码 %2C，沿既有测试口径）
    let type_65 = vec!["episodic"; 65].join("%2C");
    let resp = get(&app, &format!("/api/search?q=x&type={type_65}")).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("64"),
        "错误文案言明上限 64：{v}"
    );
}

/// M62（终审 minor-①）：段数恰在上限——scope 64 段常量串不受钳制
/// （断言非 400：查询照常执行，边界值放行不回归）。
#[tokio::test]
async fn search_multi_value_segment_count_at_limit_passes() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let scope_64 = (0..64)
        .map(|i| format!("team:s{i}"))
        .collect::<Vec<_>>()
        .join("%2C");
    let resp = get(&app, &format!("/api/search?q=x&scope={scope_64}")).await;
    assert_ne!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "64 段恰在上限，段数钳制不得触发"
    );
}

/// M62（终审 minor-②）：`?type=` 整参空串 → 400 锁测——空串经逗号切分
/// 出唯一空段走空段严格式。现状已 400 但无锁测，本测防回归。
#[tokio::test]
async fn search_type_whole_param_empty_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let resp = get(&app, "/api/search?q=x&type=").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("empty segments"),
        "整参空串走空段严格式：{v}"
    );
}

/// M62（终审 minor-②）：`?scope=` 整参空串 → 400 锁测（同 type 口径）。
#[tokio::test]
async fn search_scope_whole_param_empty_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let resp = get(&app, "/api/search?q=x&scope=").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("empty segments"),
        "整参空串走空段严格式：{v}"
    );
}

// ---- M86 A7（M62 复合过滤补排除）：not_type/not_scope REST-only 排除参数 ----

/// M86 A7：not_type/not_scope 排除——命中集 = 正面过滤结果减去排除值
/// 命中（NOT 与正面跨字段 AND）；not_scope 段级星语法沿用（尾星前缀
/// 递归排除子树）；无 not 参数零漂移（既有全量行为不回归）。
#[tokio::test]
async fn search_not_type_and_not_scope_exclude_hits() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m62_scopes(&st.lt).await;
    let app = build_router(st);

    // 基线锚（无 not 参数零漂移）：全量 4 条
    let resp = get(&app, "/api/search?q=%E5%A4%9A%E5%80%BCscope%E9%94%9A").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 4, "{body:?}");

    // not_scope 前缀段：排除 team:* 子树 {team:a, team:b:c} → {project:x, personal:hjx}
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BCscope%E9%94%9A&not_scope=team%3A*",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    let mut scopes: Vec<&str> = hits.iter().map(|h| h["scope"].as_str().unwrap()).collect();
    scopes.sort_unstable();
    assert_eq!(scopes, vec!["personal:hjx", "project:x"], "{hits:?}");

    // 正面 scope × not_scope 跨字段 AND：scope=team:* ∩ 排除 team:b* → {team:a}
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BCscope%E9%94%9A&scope=team%3A*&not_scope=team%3Ab*",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["scope"], "team:a");

    // not_scope 精确段排除单点：personal:hjx 排除 → 3 条
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BCscope%E9%94%9A&not_scope=personal%3Ahjx",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 3, "{body:?}");
}

/// M86 A7：not_type 排除（type 面）——`?not_type=episodic,semantic`
/// 排除两 type → 只剩 procedural；与正面 type 组合 = 正面并集内再排除。
#[tokio::test]
async fn search_not_type_excludes_hits() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m62_types(&st.lt).await;
    let app = build_router(st);

    // 排除 episodic+semantic → 1（procedural）
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BC%E7%B1%BB%E5%9E%8B%E9%94%9A&not_type=episodic%2Csemantic",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["type"], "procedural");

    // 正面 type 并集内再排除：type=episodic,semantic × not_type=semantic → 1（episodic）
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BC%E7%B1%BB%E5%9E%8B%E9%94%9A&type=episodic%2Csemantic&not_type=semantic",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["type"], "episodic");

    // 全排 → 空（spec 记档：极端全排场景结果为空属预期语义）
    let resp = get(
        &app,
        "/api/search?q=%E5%A4%9A%E5%80%BC%E7%B1%BB%E5%9E%8B%E9%94%9A&not_type=episodic%2Csemantic%2Cprocedural",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 0, "{body:?}");
}

/// M86 A7：not_* 空段 400——复用 `split_multi_param` 全规则（中段空/
/// 首尾逗号/纯空白段一律拒；文案直指空段）。
#[tokio::test]
async fn search_not_params_empty_segment_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    for uri in [
        // not_type：中段空 / 尾逗号
        "/api/search?q=x&not_type=episodic%2C%2Csemantic",
        "/api/search?q=x&not_type=episodic%2C",
        // not_scope：首逗号 / 尾段纯空白
        "/api/search?q=x&not_scope=%2Cteam%3Aa",
        "/api/search?q=x&not_scope=team%3Aa%2C%20",
    ] {
        let resp = get(&app, uri).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{uri}");
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().unwrap().contains("empty segments"),
            "{uri} 错误文案直指空段：{v}"
        );
    }
}

/// M86 A7：not_* 段数上限钳制——65 段 → 400 且文案言明上限 64（沿
/// `MULTI_PARAM_MAX_SEGMENTS` 正面口径）。
#[tokio::test]
async fn search_not_params_segment_count_over_limit_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let not_type_65 = vec!["episodic"; 65].join("%2C");
    let resp = get(&app, &format!("/api/search?q=x&not_type={not_type_65}")).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("64"),
        "错误文案言明上限 64：{v}"
    );

    let not_scope_65 = (0..65)
        .map(|i| format!("team:s{i}"))
        .collect::<Vec<_>>()
        .join("%2C");
    let resp = get(&app, &format!("/api/search?q=x&not_scope={not_scope_65}")).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// M86 A7：not_scope 纯星段 400——段级语法沿正面规则（任一段纯星即拒，
/// 前缀空 = 排除一切无意义）。
#[tokio::test]
async fn search_not_scope_pure_star_segment_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 整参纯星 / 混合段中的纯星段 → 同 400
    for uri in [
        "/api/search?q=x&not_scope=*",
        "/api/search?q=x&not_scope=team%3Aa%2C*",
    ] {
        let resp = get(&app, uri).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{uri}");
    }
}

/// M86 A7：not_type 非法枚举段 → 400（沿现 type 错误语义——`from_str`
/// Invalid 上抛，不静默忽略）。
#[tokio::test]
async fn search_not_type_invalid_segment_400() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    let resp = get(&app, "/api/search?q=x&not_type=bogus").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("unknown memory type"),
        "错误文案沿现语义：{v}"
    );
}

/// M62 ACL 多值语料播种：team:a / team:b 各一条（正文同含锚点
/// 「多值ACL锚」）。
async fn seed_m62_acl(lt: &Arc<Lingtai>) {
    for (i, sc) in ["team:a", "team:b"].into_iter().enumerate() {
        lt.add(NewMemory {
            type_: MemoryType::Semantic,
            scope: sc.to_string(),
            title: Some(format!("多值ACL标题{i}")),
            body: format!("多值ACL锚 正文编号{i}，内容互异"),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    }
}

/// M62（R-M62-3）：多段 ACL——**任一段 denied 即 403**（Denial 回显被拒
/// 段基；段序无关不因首段放行短路）；全授权段 → 200 命中并集；无鉴权
/// 信任态恒放行。单值 denied 零漂移锚同测。
#[tokio::test]
async fn search_scope_multi_value_any_denied_403() {
    let dir = DataDir::new();
    // bootstrap token 沿下方 create_user_via_api 显式实参（tok-m18-bootstrap）
    let (app, lt) = authed_test_app(dir.path(), "tok-m18-bootstrap");
    seed_m62_acl(&lt).await;
    // carol：team:a / team:b 显式 reader（全授权态不依赖共享 scope 的
    // 已认证兜底 reader）；personal:dave 无行 → 默认 None（M48 personal
    // 私有层）= 段 denied 面
    for sc in ["team:a", "team:b"] {
        lt.store.set_acl(sc, "carol", Role::Reader).await.unwrap();
    }
    let carol = create_user_via_api(&app, "tok-m18-bootstrap", "carol", false).await;

    // 全授权：两段 reader → 200，命中并集 2
    let resp = bearer_get(
        &app,
        &carol,
        "/api/search?q=%E5%A4%9A%E5%80%BCACL%E9%94%9A&scope=team%3Aa%2Cteam%3Ab",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "全授权段应放行");
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    let mut scopes: Vec<&str> = hits.iter().map(|h| h["scope"].as_str().unwrap()).collect();
    scopes.sort_unstable();
    assert_eq!(scopes, vec!["team:a", "team:b"], "{hits:?}");

    // 任一 denied：team:a（reader）+ personal:dave（None）→ 403，回显
    // 被拒段基（不静默裁剪段——R-M62-3 保守向）
    let resp = bearer_get(
        &app,
        &carol,
        "/api/search?q=%E5%A4%9A%E5%80%BCACL%E9%94%9A&scope=team%3Aa%2Cpersonal%3Adave",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "任一段 denied 即 403");
    let v = json_body(resp).await;
    assert_eq!(
        v["error"], "forbidden for scope personal:dave as reader",
        "403 体回显被拒段基：{v}"
    );
    // denied 段在前同 403（段序无关）
    let resp = bearer_get(
        &app,
        &carol,
        "/api/search?q=%E5%A4%9A%E5%80%BCACL%E9%94%9A&scope=personal%3Adave%2Cteam%3Aa",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "denied 段在前同 403");

    // 单值 denied 零漂移锚：仅 personal:dave → 403（M9 既有门形态）
    let resp = bearer_get(
        &app,
        &carol,
        "/api/search?q=%E5%A4%9A%E5%80%BCACL%E9%94%9A&scope=personal%3Adave",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "单值越权现状 403");

    // 无鉴权信任态：同多段请求恒放行 → 200（ScopeGuard::trusted）
    let dir2 = DataDir::new();
    let st2 = test_state(dir2.path());
    seed_m62_acl(&st2.lt).await;
    let app2 = build_router(st2);
    let resp = get(
        &app2,
        "/api/search?q=%E5%A4%9A%E5%80%BCACL%E9%94%9A&scope=team%3Aa%2Cpersonal%3Adave",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "无鉴权信任态恒放行");
}

/// `?explain=1`：每条命中附 explain 分解（恒等式 + 降级路字段缺失形态）；
/// 无参数响应形状零变化（无 explain 键）；非法取值 400。
#[tokio::test]
async fn api_search_explain_param_shape_and_identity() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m11_corpus(&st.lt).await;
    let app = build_router(st);

    // explain=1：无 embedder（纯 BM25 降级路）→ vec_rank 缺失、bm25_rank
    // 在场、恒等式成立；权重缺省全 0（facade 未注入）→ final = rrf、
    // recency_boost 缺失、confidence_w = 0
    let resp = get(&app, "/api/search?q=explain%E9%94%9A&explain=1").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert!(!hits.is_empty());
    for h in hits {
        let e = h["explain"].as_object().expect("explain=1 每条附分解");
        assert!(e.get("vec_rank").is_none(), "无 embedder → vec_rank 缺失");
        assert!(e["bm25_rank"].as_u64().is_some());
        assert!(e.get("recency_boost").is_none(), "权重关 → 缺失");
        assert_eq!(e["confidence_w"].as_f64().unwrap_or(-1.0), 0.0);
        let rrf = e["rrf"].as_f64().unwrap();
        let final_v = e["final"].as_f64().unwrap();
        assert!((final_v - rrf).abs() < 1e-5, "final = rrf（权重关）：{e:?}");
    }

    // 无参数：响应形状零变化（无 explain 键）
    let resp = get(&app, "/api/search?q=explain%E9%94%9A").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    for h in body["hits"].as_array().unwrap() {
        assert!(h.get("explain").is_none(), "无参数不带 explain 键");
    }

    // 非法取值 400
    let resp = get(&app, "/api/search?q=x&explain=yes").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    // true 取值合法
    let resp = get(&app, "/api/search?q=explain%E9%94%9A&explain=true").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert!(
        body["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h.get("explain").is_some())
    );
}

/// A2 消费面核验（M86 T6）：`/api/search` 两路（explain / 非 explain）命中
/// 条目均为 **MemoryDto 投影**（SearchHit 原生键不进 REST 响应——id/score/
/// snippet 无一在场），`sources` 经 MemoryDto 呈现且 explain 分支同附不丢。
/// 锁定该可见性（消费方免二次 source_view）防后续重复立项放大（backlog
/// §二防误报复核表同行记档）。
#[tokio::test]
async fn api_search_sources_visible_on_both_faces() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    lt_seed_a2_sources_row(&st.lt).await;
    let app = build_router(st);

    // explain=1：逐条附分解的同时 sources 键在场（MemoryDto 投影）
    let resp = get(
        &app,
        "/api/search?q=A2%E6%BA%AF%E6%BA%90%E9%94%9A&explain=1",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert!(!hits.is_empty(), "样本本身应命中（锁样本有效性）");
    for h in hits {
        assert_eq!(
            h["sources"],
            serde_json::json!(["lt:t:m1/sess/0003"]),
            "explain 面 sources 经 MemoryDto 在场"
        );
        assert!(h.get("explain").is_some(), "explain=1 每条附分解");
        assert!(
            h.get("snippet").is_none() && h.get("score").is_none(),
            "SearchHit 原生键不进 REST 响应（MemoryDto 投影面）"
        );
    }

    // 非 explain 路：MemoryDto 直出，sources 同在场（现状锁定，零改动）
    let resp = get(&app, "/api/search?q=A2%E6%BA%AF%E6%BA%90%E9%94%9A").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let hits = body["hits"].as_array().unwrap();
    assert!(!hits.is_empty());
    for h in hits {
        assert_eq!(
            h["sources"],
            serde_json::json!(["lt:t:m1/sess/0003"]),
            "非 explain 面 sources 同在场"
        );
        assert!(h.get("explain").is_none(), "无参数不带 explain 键");
    }
}

/// A2 消费面测试的播种：单行带 sources 指针（active），正文含锚点
/// 「A2溯源锚」。
async fn lt_seed_a2_sources_row(lt: &Arc<Lingtai>) {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".to_string(),
        title: Some("A2 消费面样本".into()),
        body: "A2溯源锚 REST 消费面核验正文".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec!["lt:t:m1/sess/0003".into()],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
}

// ---- M13 Task A：since/until 时间区间过滤（REST 面） ----

/// 时间语料播种：按插入序 5 行（行间 5ms 确定性分隔）——a(team:eng/active)、
/// b(team:eng:be/active)、c(team:ops/active)、d(personal:hjx/active)、
/// e(team:eng:fe/pending)，正文全带锚点「时间REST锚」；返回 tag→(id)。
async fn seed_time_rows(lt: &Arc<Lingtai>) -> Vec<(char, String)> {
    let plan = [
        ('a', "team:eng", MemoryStatus::Active),
        ('b', "team:eng:be", MemoryStatus::Active),
        ('c', "team:ops", MemoryStatus::Active),
        ('d', "personal:hjx", MemoryStatus::Active),
        ('e', "team:eng:fe", MemoryStatus::Pending),
    ];
    let mut out = Vec::new();
    for (tag, sc, st) in plan {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: sc.to_string(),
                title: Some(format!("时间标题{tag}")),
                body: format!("时间REST锚 正文{tag}，内容互异以稳定词法得分"),
                confidence: 0.9,
                status: st,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        out.push((tag, m.id));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    out
}

/// GET /api/memories 的 since/until：闭区间两端恰好命中、+08:00 与 Z 同
/// 时刻同结果集、非法/无时区/空串 400、与 scope 前缀 + status 组合 AND、
/// 分页在时间过滤下精确、无参数零漂移。
#[tokio::test]
async fn api_memories_since_until_time_filter() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    let seed = seed_time_rows(&st.lt).await;
    let lt = st.lt.clone();
    let app = build_router(st);

    // 无参数零漂移：全量 5 行（wire 不带 created_at——Dto 只有 modified_at，
    // 时间界从 store 侧取）
    let resp = get(&app, "/api/memories?limit=100").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let arr = body.as_array().unwrap();
    assert_eq!(arr.len(), 5, "无参数零漂移：全量 5 行");
    let all = lt
        .store
        .list_memories(None, None, None, None, None, 100, 0)
        .await
        .unwrap();
    assert_eq!(all.len(), 5);
    let created_of = |tag: char| -> String {
        let id = &seed.iter().find(|(t, _)| *t == tag).unwrap().1;
        all.iter().find(|m| m.id == *id).unwrap().created_at.clone()
    };
    let ids_of = |body: serde_json::Value| -> Vec<char> {
        let mut v: Vec<char> = body
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                let id = m["id"].as_str().unwrap();
                seed.iter().find(|(_, i)| i == id).unwrap().0
            })
            .collect();
        v.sort_unstable();
        v
    };

    // since = b 的 created_at（URL 编码后的 RFC3339 串）：闭下界恰好命中 b
    let since_b = urlencode(&created_of('b'));
    let resp = get(&app, &format!("/api/memories?since={since_b}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(ids_of(json_body(resp).await), vec!['b', 'c', 'd', 'e']);

    // until = b 的 created_at：闭上界恰好命中 b
    let until_b = urlencode(&created_of('b'));
    let resp = get(&app, &format!("/api/memories?until={until_b}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(ids_of(json_body(resp).await), vec!['a', 'b']);

    // 跨时区等价：b 时刻改写 +08:00 表达 → 同结果集
    let cst = chrono::DateTime::parse_from_rfc3339(&created_of('b'))
        .unwrap()
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    assert!(cst.ends_with("+08:00"), "前置：+08:00 形态");
    let resp = get(&app, &format!("/api/memories?since={}", urlencode(&cst))).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(ids_of(json_body(resp).await), vec!['b', 'c', 'd', 'e']);

    // 组合：scope 前缀 + since（team:eng* 子树 ≥b：b + e；e 是 pending）
    let resp = get(
        &app,
        &format!("/api/memories?scope=team%3Aeng%2A&since={since_b}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(ids_of(json_body(resp).await), vec!['b', 'e']);
    // 再叠 status=active → 只 b
    let resp = get(
        &app,
        &format!("/api/memories?scope=team%3Aeng%2A&status=active&since={since_b}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(ids_of(json_body(resp).await), vec!['b']);

    // 分页精确：since=a 全集按 modified_at DESC = [e,d,c,b,a]，
    // limit=2 offset=1 → {c,d}
    let since_a = urlencode(&created_of('a'));
    let resp = get(
        &app,
        &format!("/api/memories?since={since_a}&limit=2&offset=1"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(ids_of(json_body(resp).await), vec!['c', 'd']);

    // 400：无时区 / 垃圾串 / 空串（since 与 until 同口径）
    for bad in ["2026-11-18T00%3A00%3A00", "garbage", "2026-11-18", ""] {
        let resp = get(&app, &format!("/api/memories?since={bad}")).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "since={bad:?}");
        let resp = get(&app, &format!("/api/memories?until={bad}")).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "until={bad:?}");
    }
    // 空串（出现但空白）按 R-FU-2 严格式 400
    let resp = get(&app, "/api/memories?since=%20%20").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// GET /api/search 的 since/until：命中集按时间收口（无 embedder 纯 BM25
/// 降级路同语义）、与 scope 前缀组合 AND、explain=1 形状不受影响、
/// 非法值 400。
#[tokio::test]
async fn api_search_since_until_time_filter() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    let seed = seed_time_rows(&st.lt).await;
    let lt = st.lt.clone();
    let app = build_router(st);

    let resp = get(
        &app,
        "/api/search?q=%E6%97%B6%E9%97%B4REST%E9%94%9A&limit=100",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let arr = body["hits"].as_array().unwrap();
    // R-B15-1：pending（e）退出检索默认命中集——全量 4 命中
    assert_eq!(arr.len(), 4, "无参数零漂移：默认面 4 命中");
    let all = lt
        .store
        .list_memories(None, None, None, None, None, 100, 0)
        .await
        .unwrap();
    let created_of = |tag: char| -> String {
        let id = &seed.iter().find(|(t, _)| *t == tag).unwrap().1;
        all.iter().find(|m| m.id == *id).unwrap().created_at.clone()
    };
    let tags_of = |body: serde_json::Value| -> Vec<char> {
        let mut v: Vec<char> = body["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                let id = m["id"].as_str().unwrap();
                seed.iter().find(|(_, i)| i == id).unwrap().0
            })
            .collect();
        v.sort_unstable();
        v
    };

    // since = b：界外 a 不命中
    let since_b = urlencode(&created_of('b'));
    let resp = get(
        &app,
        &format!("/api/search?q=%E6%97%B6%E9%97%B4REST%E9%94%9A&since={since_b}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(tags_of(json_body(resp).await), vec!['b', 'c', 'd']);

    // until = b：闭上界恰好命中
    let resp = get(
        &app,
        &format!("/api/search?q=%E6%97%B6%E9%97%B4REST%E9%94%9A&until={since_b}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(tags_of(json_body(resp).await), vec!['a', 'b']);

    // 组合：scope 前缀 + since
    let resp = get(
        &app,
        &format!(
            "/api/search?q=%E6%97%B6%E9%97%B4REST%E9%94%9A&scope=team%3Aeng%2A&since={since_b}"
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // R-B15-1：e 是 pending 默认不命中——scope+since 仅 b
    assert_eq!(tags_of(json_body(resp).await), vec!['b']);

    // explain=1 与 since 组合：explain 形状不受影响（过滤发生在融合前，
    // 恒等式照常成立）
    let resp = get(
        &app,
        &format!("/api/search?q=%E6%97%B6%E9%97%B4REST%E9%94%9A&since={since_b}&explain=1"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    for h in body["hits"].as_array().unwrap() {
        let e = h["explain"].as_object().expect("explain=1 每条附分解");
        assert!(e["bm25_rank"].as_u64().is_some());
        assert!(e.get("vec_rank").is_none(), "无 embedder → 缺失");
        let rrf = e["rrf"].as_f64().unwrap();
        let final_v = e["final"].as_f64().unwrap();
        assert!((final_v - rrf).abs() < 1e-5);
    }

    // 400：无时区 / 垃圾（search 端点同口径）
    let resp = get(&app, "/api/search?q=x&since=2026-11-18T00%3A00%3A00").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = get(&app, "/api/search?q=x&until=garbage").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// 百分号编码（RFC3339 里的 : + 字符进查询串）。
fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---- M17：[search] query_rewrite 查询改写 + explain 顶层 rewritten_query ----

/// 起 chat 改写 mock：POST 恒回 `choices[0].message.content = reply`
/// （沿 core 侧 M17 rewrite_mock 样式——serve 侧此前只有 embed mock）。
async fn chat_rewrite_mock(server: &MockServer, reply: &'static str) {
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": reply}}]
        })))
        .mount(server)
        .await;
}

/// 指向 mock 的改写器客户端（serve 接线同款构造）。
fn rewriter_for(base: &str) -> lingtai_llm::ChatClient {
    lingtai_llm::ChatClient::new(&lingtai_llm::ChatCfg {
        base_url: base.to_string(),
        model: "test-model".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    })
    .unwrap()
}

/// 改写发生时：explain=1 响应顶层出现 `rewritten_query`（值 = 改写产物），
/// hits 由改写产物驱动 BM25（语料与原查询零词重叠——命中即证明改写生效）；
/// 无 explain 参数的响应顶层形状零变化（仅 hits 键——改写是服务端行为，
/// explain 只是可见性）。恰两次 chat 调用（explain 与非 explain 各一）。
#[tokio::test]
async fn api_search_explain_rewritten_query_top_level_and_default_shape() {
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    // 语料只含改写后关键词、与原查询零词重叠（沿 core 侧 M17 测试语料）
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("部署笔记".into()),
        body: "部署需要 keyword甲 与 keyword乙 两项前置工作".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    let q = urlencode("生产环境怎么配参数");
    // 前置：未注入改写器 → 原查询零命中（无词重叠）
    let resp = get(&app, &format!("/api/search?q={q}&explain=1")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert!(
        body["hits"].as_array().unwrap().is_empty(),
        "前置：{body:?}"
    );
    assert!(body.get("rewritten_query").is_none(), "未改写无顶层键");

    let server = MockServer::start().await;
    chat_rewrite_mock(&server, "keyword甲 keyword乙").await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));

    // explain=1：顶层 rewritten_query 在位，hits 正常（改写产物驱动）
    let resp = get(&app, &format!("/api/search?q={q}&explain=1")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(
        body["rewritten_query"].as_str().unwrap(),
        "keyword甲 keyword乙"
    );
    let hits = body["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].get("explain").is_some(), "explain=1 每条附分解");

    // 无 explain：改写产物不可见（rewritten_* 缺席；retrieval 为 additive
    // 低置信键，thin 场景可在场）
    let resp = get(&app, &format!("/api/search?q={q}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert!(
        body.as_object()
            .unwrap()
            .keys()
            .all(|k| k == "hits" || k == "retrieval"),
        "非 explain 仅 hits/retrieval：{body:?}"
    );
    assert_eq!(body["hits"].as_array().unwrap().len(), 1);

    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "恰两次 chat 改写调用（explain 与非 explain 各一）"
    );
}

/// query_rewrite 缺省（不写键）零漂移：检索正常跑、响应无 rewritten_query
/// 键。注：本测试直建 app state（不经配置接线路径），chat 调用计数的
/// 真锁在 lib.rs `wire_query_rewriter_double_gate_matrix`（决策面）与
/// 上文 explain 测试的 received_requests 计数（路由面，mock 实接线）。
#[tokio::test]
async fn api_search_query_rewrite_default_off_no_rewritten_key() {
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: None,
        body: "改写缺省锚 正文内容若干".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    let q = urlencode("改写缺省锚");
    let resp = get(&app, &format!("/api/search?q={q}&explain=1")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert!(!body["hits"].as_array().unwrap().is_empty(), "检索正常跑");
    assert!(
        body.get("rewritten_query").is_none(),
        "缺省无顶层键：{body:?}"
    );
}

/// R-M17-3 降级面：query_rewrite = true 但未配置 `[llm.chat]` → 接线不
/// 注入（决策面见 lib.rs wire_query_rewriter 测试），搜索仍 200 原行为、
/// 无 rewritten_query 键（降级不报错不阻断）。
#[tokio::test]
async fn api_search_query_rewrite_without_chat_degrades_to_200() {
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: None,
        body: "改写降级锚 正文内容若干".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    let q = urlencode("改写降级锚");
    let resp = get(&app, &format!("/api/search?q={q}&explain=1")).await;
    assert_eq!(resp.status(), StatusCode::OK, "降级不报错，检索照常");
    let body = json_body(resp).await;
    assert!(!body["hits"].as_array().unwrap().is_empty());
    assert!(body.get("rewritten_query").is_none());
}

/// M60（R-M60-7）：explain 口顶层 `rewritten_time` 带外透出（与
/// rewritten_query 同面）。双行产物（关键词 + `TIME:` 时间行）→
/// explain=1 顶层出现 `rewritten_time` 对象（`since`/`until` 归一 UTC
/// 定宽形态断言——+08:00 偏移进、Z 出锚归一）；时间窗在语料
/// created_at 之前 → 关键词命中的 hits 被时间档滤空（过滤生效在
/// serve 面的可见回归）。单行产物（无次行）→ 键缺席（skip-None，
/// rewritten_query 照在——收窄只对新键）。非 explain 口 → 顶层仅
/// hits（带外归一丢，面现状零漂移）。
#[tokio::test]
async fn api_search_explain_rewritten_time_top_level_and_skip_none() {
    let dir = DataDir::new();
    let (lt, app) = state_with_embedder(dir.path(), None);
    // 语料只含改写后关键词、与原查询零词重叠（沿 M17 测试语料形态）
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("时间档锚".into()),
        body: "部署需要 keyword甲 与 keyword乙 两项前置工作".into(),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap();
    let q = urlencode("上周生产环境怎么配参数");
    // 前置：未注入改写器 → 原查询零命中、无 rewritten_time 键
    let resp = get(&app, &format!("/api/search?q={q}&explain=1")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert!(
        body["hits"].as_array().unwrap().is_empty(),
        "前置：{body:?}"
    );
    assert!(body.get("rewritten_time").is_none(), "未改写无顶层键");

    // 双行产物：TIME 窗 2026-11-16（+08:00 偏移，锚归一）~ 2026-11-23
    // 恒在语料 created_at（now）之前 → 关键词命中被时间档滤空，带外键
    // 仍如实呈现解析产物（呈现态 ≠ 过滤生效态）
    let server = MockServer::start().await;
    chat_rewrite_mock(
        &server,
        "keyword甲 keyword乙\nTIME:2026-11-16T00:00:00+08:00|2026-11-23T00:00:00Z",
    )
    .await;
    lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
    let resp = get(&app, &format!("/api/search?q={q}&explain=1")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(
        body["rewritten_query"].as_str().unwrap(),
        "keyword甲 keyword乙",
        "首行关键词照常透出：{body:?}"
    );
    let t = body["rewritten_time"]
        .as_object()
        .expect("双行产物 → 顶层 rewritten_time");
    assert_eq!(
        t["since"].as_str().unwrap(),
        "2026-11-15T16:00:00.000000000Z",
        "+08:00 偏移进 → UTC 定宽出：{t:?}"
    );
    assert_eq!(
        t["until"].as_str().unwrap(),
        "2026-11-23T00:00:00.000000000Z"
    );
    assert!(
        body["hits"].as_array().unwrap().is_empty(),
        "时间窗在语料 created_at 之前 → 命中被时间档滤空：{body:?}"
    );

    // 非 explain：带外归一丢（rewritten_* 缺席；retrieval 为 additive
    // 低置信键，thin 场景可在场）
    let resp = get(&app, &format!("/api/search?q={q}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert!(
        body.as_object()
            .unwrap()
            .keys()
            .all(|k| k == "hits" || k == "retrieval"),
        "非 explain 仅 hits/retrieval：{body:?}"
    );
    assert!(body["hits"].as_array().unwrap().is_empty());

    // 单行产物（无 TIME: 次行）→ skip-None：rewritten_query 照在、
    // rewritten_time 缺席；无时间过滤 → hits 恢复命中
    let server2 = MockServer::start().await;
    chat_rewrite_mock(&server2, "keyword甲 keyword乙").await;
    lt.set_query_rewriter(Some(rewriter_for(&server2.uri())));
    let resp = get(&app, &format!("/api/search?q={q}&explain=1")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(
        body["rewritten_query"].as_str().unwrap(),
        "keyword甲 keyword乙"
    );
    assert!(
        body.get("rewritten_time").is_none(),
        "无次行 → skip-None 缺席：{body:?}"
    );
    assert_eq!(body["hits"].as_array().unwrap().len(), 1);

    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "恰两次 chat 改写调用（explain 与非 explain 各一）"
    );
    assert_eq!(
        server2.received_requests().await.unwrap().len(),
        1,
        "单行产物路恰一次 chat 调用"
    );
}

// ---- M42（Task 1，R-M42-1）：serve run() 接线行为级锚 ----
//
// M41 终审 F-2 补漏：run() 内 `default_scope = dream_default_scope(&cfg)` 与
// `owner: dream_owner(&cfg)` 两行接线此前无行为级防线（既有防线是 lib.rs
// helper 单测 + local.rs 集成测**手工复刻**接线——删接线行无任何测试红）。
// 本组用真 `run(cfg)` 起服（tokio::spawn + 轮询 /api/index 就绪，bin_e2e
// 就绪探测同款）→ /mcp 三步会话直连工具，锚住两行接线的端到端行为
// （default_scope 行：memory_add 缺省落点；owner 行：无身份 memory_edit
// 属主回落）；tests/mcp_identity.rs 另有同形复刻例（手工装配属主）锁
// 身份门回落语义本身。

/// 真 `run(cfg)` 起服：随机端口（bind :0 取号后释放，racy 窗口对测试
/// 可接受——bin_e2e 先例）+ sqlite 临时目录 + 可选 `[dream]
/// default_user` 覆盖。就绪后返回 (基地址, 数据目录 guard)；run() 提前
/// 退出（bind 失败等）经 oneshot 快败带原因，不空等 20s 超时。
/// M45 T3 起 build/dims 等全量配置面经 [`spawn_run_serve_cfg`]（本函数
/// = dream 覆盖 + 缺省其余的最简形态）。
async fn spawn_run_serve(default_user: Option<&str>) -> (String, DataDir) {
    let cfg = ServeConfig {
        dream: match default_user {
            Some(u) => DreamCfg {
                default_user: u.into(),
                ..Default::default()
            },
            None => DreamCfg::default(),
        },
        ..Default::default()
    };
    spawn_run_serve_cfg(cfg, DataDir::new(), None).await
}

/// [`spawn_run_serve`] 的全量 cfg 形态（M45 T3）：调用方自带
/// `ServeConfig`（`[llm.embedding]` 等按需注入——
/// run() 配置接线锚需要真配置面起服）；`server.bind` 与
/// `storage.data_dir` 由本 helper 覆写（随机端口 + 传入目录），就绪
/// 探测与快败语义与 [`spawn_run_serve`] 同源。`probe_token`：鉴权开启的
/// 形态下 `/api/index` 对无凭据请求答 401，就绪探测须带 bootstrap token。
async fn spawn_run_serve_cfg(
    mut cfg: ServeConfig,
    dir: DataDir,
    probe_token: Option<&str>,
) -> (String, DataDir) {
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    cfg.server.bind = format!("127.0.0.1:{port}");
    cfg.storage.data_dir = dir.path().display().to_string();
    let (err_tx, mut err_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let res = run(cfg).await;
        // 接收端在测试就绪后即弃——发送失败静默（正常 teardown 路径）
        let _ = err_tx.send(res.map(|()| String::new()).map_err(|e| e.to_string()));
    });
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let mut ready = false;
    for _ in 0..100 {
        let mut probe = client.get(format!("{base}/api/index"));
        if let Some(token) = probe_token {
            probe = probe.bearer_auth(token);
        }
        if let Ok(Ok(r)) = tokio::time::timeout(Duration::from_secs(2), probe.send()).await
            && r.status().as_u16() == 200
        {
            ready = true;
            break;
        }
        if let Ok(msg) = err_rx.try_recv() {
            panic!("run() 提前退出（未就绪即返回）：{msg:?}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(ready, "serve 20s 内未就绪：{base}");
    (base, dir)
}

/// 经 /mcp 三步会话（initialize → notifications/initialized →
/// tools/call；与 local.rs 验收流同源）跑一次工具调用，返回 tools/call
/// 的（SSE）响应体文本。
async fn mcp_tools_call(base: &str, name: &str, arguments: serde_json::Value) -> String {
    let client = reqwest::Client::new();
    let init = client
        .post(format!("{base}/mcp"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(init.status().as_u16(), 200, "initialize 应 200");
    let sid = init
        .headers()
        .get("mcp-session-id")
        .expect("initialize 应下发 mcp-session-id")
        .to_str()
        .unwrap()
        .to_string();
    client
        .post(format!("{base}/mcp"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", &sid)
        .body(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .send()
        .await
        .unwrap();
    client
        .post(format!("{base}/mcp"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", &sid)
        .body(
            serde_json::json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

/// SSE 体 → tools/call 的 JSON-RPC 响应 JSON（`data:` 行逐行解析，取含
/// `result` 或 `error` 键的首行；形态同 tests/mcp_identity.rs 的同名助手）。
fn sse_rpc_json(body: &str) -> serde_json::Value {
    body.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("data 行应为合法 JSON"))
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .unwrap_or_else(|| panic!("SSE 体应含 JSON-RPC 响应：{body}"))
}

/// 经真起服面播种一条 active episodic（/mcp memory_add 显式 scope → REST
/// status 翻 active——提案校验链要求目标 active），返回行 id。
async fn seed_active_via_run_serve(base: &str, scope: &str) -> String {
    let body = mcp_tools_call(
        base,
        "memory_add",
        serde_json::json!({
            "type": "episodic", "scope": scope,
            "body": format!("owner 接线锚目标行：{scope}")
        }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(msg.get("error").is_none(), "播种应成功：{msg}");
    let id = tool_payload(&msg)["id"]
        .as_str()
        .expect("播种响应含 id")
        .to_string();
    let resp = reqwest::Client::new()
        .post(format!("{base}/api/memories/{id}/status"))
        .header("content-type", "application/json")
        .body(r#"{"status":"active","reason":"seed"}"#.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "播种行翻 active：{id}");
    id
}

/// 锚形态（R-M42-1）：`[dream] default_user = "accept"` 部署 → 真
/// `run()` 组装的 /mcp 直连面下 `memory_add` 无 scope 落
/// `personal:accept`（`dream_default_scope` 接线行）。删 run() 该接线行
/// （退化为 pre-M41 硬编码 "personal:default"）→ 本测必红。
#[tokio::test]
async fn run_wiring_memory_add_default_scope_follows_dream_default_user() {
    let (base, _dir) = spawn_run_serve(Some("accept")).await;

    let body = mcp_tools_call(
        &base,
        "memory_add",
        serde_json::json!({
            "type": "semantic",
            "body": "M42 run() 缺省落点锚正文：accept 部署锚点"
        }),
    )
    .await;
    assert!(
        body.contains("personal:accept"),
        "memory_add 无 scope 应落 personal:accept（run() dream_default_scope 接线）：{body}"
    );
    assert!(
        !body.contains("personal:default"),
        "不得再落缺省 personal:default（owner 错位）：{body}"
    );
}

/// 现状锁形态：`default_user` 缺省（"default"）→ memory_add 无 scope 落
/// personal:default（M41 接线前行为逐字节不变——缺省部署零漂移）。
#[tokio::test]
async fn run_wiring_memory_add_default_scope_defaults_to_default() {
    let (base, _dir) = spawn_run_serve(None).await;

    let body = mcp_tools_call(
        &base,
        "memory_add",
        serde_json::json!({
            "type": "semantic",
            "body": "M42 run() 缺省形态锁正文：default 部署锚点"
        }),
    )
    .await;
    assert!(
        body.contains("personal:default"),
        "缺省 memory_add 无 scope 应保持 personal:default（零漂移）：{body}"
    );
    assert!(
        !body.contains("personal:accept"),
        "缺省部署不得漂到 personal:accept：{body}"
    );
}

/// 锚形态：`[dream] default_user = "accept"` 部署的真 `run()` 起服下，
/// 无身份 /mcp 会话调 `memory_edit`——`personal:accept` 目标行放行并同
/// 调用自动应用（无鉴权缺省自动审），`personal:bob` 目标行拒（owner 接线行）。
#[tokio::test]
async fn run_wiring_direct_owner_follows_dream_default_user() {
    let (base, _dir) = spawn_run_serve(Some("accept")).await;
    let accept_id = seed_active_via_run_serve(&base, "personal:accept").await;
    let bob_id = seed_active_via_run_serve(&base, "personal:bob").await;

    // 正臂：配置属主本人库目标行 → 同调用自动应用（返回目标行）
    let body = mcp_tools_call(
        &base,
        "memory_edit",
        serde_json::json!({ "id": accept_id, "body": "owner 接线锚正臂修正正文。" }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(
        msg.get("error").is_none(),
        "本人库目标行应放行（属主 = dream_owner 接线）：{msg}"
    );
    let applied = tool_payload(&msg);
    assert_eq!(
        applied["id"],
        serde_json::json!(accept_id),
        "本人库提案同调用内自动应用，返回目标行：{applied}"
    );
    assert_eq!(applied["status"], serde_json::json!("active"));
    assert_eq!(
        applied["body"],
        serde_json::json!("owner 接线锚正臂修正正文。")
    );

    // 负臂：他人库目标行 → invalid_params「outside operator scope」
    let body = mcp_tools_call(
        &base,
        "memory_edit",
        serde_json::json!({ "id": bob_id, "body": "owner 接线锚负臂修正正文。" }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32602),
        "他人库目标行须 invalid_params：{msg}"
    );
    assert!(
        msg["error"]["message"]
            .as_str()
            .expect("error 应有 message")
            .contains("outside operator scope"),
        "配置 owner 门文案锚：{msg}"
    );
}

/// 现状锁形态：`default_user` 缺省（"default"）→ 无身份 memory_edit 在
/// `personal:default` 域内放行并自动应用（缺省部署属主回落）。
#[tokio::test]
async fn run_wiring_direct_owner_defaults_to_default() {
    let (base, _dir) = spawn_run_serve(None).await;
    let mine = seed_active_via_run_serve(&base, "personal:default").await;

    let body = mcp_tools_call(
        &base,
        "memory_edit",
        serde_json::json!({ "id": mine, "body": "owner 缺省形态锁修正正文。" }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(
        msg.get("error").is_none(),
        "缺省属主域内应放行（owner=default 现状）：{msg}"
    );
    let applied = tool_payload(&msg);
    assert_eq!(
        applied["id"],
        serde_json::json!(mine),
        "缺省部署的个人库提案同调用内自动应用：{applied}"
    );
    assert_eq!(applied["status"], serde_json::json!("active"));
}

/// 登录限流接线锚的起服配置：`[auth.ldap]`（地址指向不存在的端口——用例
/// 只用空口令，计失败且不外呼，不依赖目录）+ bootstrap token（就绪探测用）
/// + 按用例给的两个阈值与受信代理名单。
fn ldap_throttle_cfg(probe: &str, per_account: u32, per_ip: u32, trusted: &[&str]) -> ServeConfig {
    ServeConfig {
        auth: Some(lingtai_server::AuthSection {
            ldap: Some(lingtai_server::LdapCfg {
                url: "ldap://127.0.0.1:1".into(),
                dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
                login_max_failures_per_account: per_account,
                login_max_failures_per_ip: per_ip,
                ..lingtai_server::LdapCfg::default()
            }),
            oauth: None,
        }),
        server: lingtai_server::ServerCfg {
            auth_token: Some(probe.into()),
            trusted_proxies: trusted.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 空口令登录（计失败、不外呼）；`forged` = 自填的 `X-Forwarded-For`。
/// 返回状态码。
async fn forged_login(base: &str, forged: &str, account: &str) -> u16 {
    reqwest::Client::new()
        .post(format!("{base}/api/auth/login"))
        .header("x-forwarded-for", forged)
        .json(&serde_json::json!({ "username": account, "password": "" }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// 接线锚：run() 把 `[auth.ldap]` 的两个阈值键各装进登录失败限流自己的
/// 维度（删掉接线行、恒用缺省策略的话此前只有真进程冒烟看得出来）。真
/// 起服，账号阈值配 2、地址阈值配 3、受信代理 127.0.0.1，两次都走转发头：
/// - 同一账号换着地址连打三次——前两次 401（早拒，各计一次失败），第三
///   次 429。账号键没接过去（缺省 10）或两个键接反了（账号阈值成了 3），
///   第三次都是 401；
/// - 同一个地址换着账号连打四次——前三次 401，第四次 429。地址键没接
///   过去（缺省 30）第四次仍是 401；接反了（地址阈值成了 2）是
///   `[401, 401, 429, 429]`。
#[tokio::test]
async fn run_wiring_login_throttle_takes_its_thresholds_from_ldap_config() {
    let probe = "tok-run-wiring-login-throttle";
    let (base, _dir) = spawn_run_serve_cfg(
        ldap_throttle_cfg(probe, 2, 3, &["127.0.0.1"]),
        DataDir::new(),
        Some(probe),
    )
    .await;
    let client = reqwest::Client::new();
    let mut statuses = Vec::new();
    let mut retry_after = Vec::new();
    for forged in ["198.51.100.1", "198.51.100.2", "198.51.100.3"] {
        let resp = client
            .post(format!("{base}/api/auth/login"))
            .header("x-forwarded-for", forged)
            .json(&serde_json::json!({ "username": "alice", "password": "" }))
            .send()
            .await
            .unwrap();
        statuses.push(resp.status().as_u16());
        retry_after.push(
            resp.headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
        );
    }
    assert_eq!(
        statuses,
        [401, 401, 429],
        "账号阈值 2 经 run() 装进账号维度：{statuses:?}"
    );
    assert!(
        retry_after[2].is_some() && retry_after[..2] == [None, None],
        "只有被拒的那次带 Retry-After：{retry_after:?}"
    );
    let mut statuses = Vec::new();
    for account in ["bob", "carol", "dave", "erin"] {
        statuses.push(forged_login(&base, "198.51.100.9", account).await);
    }
    assert_eq!(
        statuses,
        [401, 401, 401, 429],
        "地址阈值 3 经 run() 装进地址维度：{statuses:?}"
    );
}

/// 接线锚：run() 把 `[server] trusted_proxies` 交给登录失败限流的地址维度
///（漏了这一步，反代之后的全部客户端共用代理那一个地址窗）。真起服，受信
/// 代理 = 127.0.0.1，地址阈值配 2、账号阈值放到够不着：同一自填地址第三次
/// 429，换一个自填地址又是新窗——名单没接过去的话键恒为对端，第四次起
/// 全是 429。
#[tokio::test]
async fn run_wiring_login_throttle_gets_the_trusted_proxy_list() {
    let probe = "tok-run-wiring-trusted-proxies";
    let (base, _dir) = spawn_run_serve_cfg(
        ldap_throttle_cfg(probe, 100, 2, &["127.0.0.1"]),
        DataDir::new(),
        Some(probe),
    )
    .await;
    let mut statuses = Vec::new();
    for forged in [
        "198.51.100.1",
        "198.51.100.1",
        "198.51.100.1",
        "198.51.100.2",
        "198.51.100.2",
        "198.51.100.2",
    ] {
        statuses.push(forged_login(&base, forged, "alice").await);
    }
    assert_eq!(
        statuses,
        [401, 401, 429, 401, 401, 429],
        "转发头里的地址是地址维度的键"
    );
}

// ---- M42（Task 3，M34 终审 Minor-1）：serve 面 archived 可见性/可达性钉死 ----
//
// M34 终审 Minor-1 补漏：archived 可达性（R-M34-2：按 id get 放行、状态
// 如实）此前只有 mcp 面的 mock（rest.rs）/direct（direct.rs）级覆盖，
// serve 路由层无钉死——未来善意加 status 滤会静默破坏溯源下钻契约。
// 本组一次构造 active+archived 各一，四断言一组钉死「检索可见性 ≠
// 溯源可达」的分离语义：
// ① /api/search 永不命中 archived（索引面仅 Active/Pending 可见）；
// ② /api/memories 审核列表（Ruling R-M2-1）**不按检索可见性过滤**——
//    archived 行在场且 status 如实；可见性过滤是**消费方的显式参数**
//    （watch/gen 的 `?status=active` 形态不含 archived；`?status=archived`
//    恰好圈出归档行——审计通道）。注：brief 原文作「列表不出现」，与
//    R-M2-1（api/memories.rs 既有 ruling + watch/gen 消费现场）相反——实现按仓库
//    现状语义钉（见 task-3 报告选型论证）；
// ③ GET /api/memories/{id} 按 id 可达（M30 升格归档原件可溯源）；
// ④ /mcp memory_get（MCP 面）同样可达。
//
// 形态选型（brief 论证项）：被钉的是 serve 路由行为（处理器过滤逻辑 +
// /mcp 挂载），run() 只贡献配置解析/TCP 监听（其接线已由上方 run_wiring
// 两测锚住）——AppState 手工组装 + build_router + oneshot 即最小充分面，
// 且四断言共享同一 router/同一批行，一组语义闭合（spawn_run_serve 真起
// TCP 对本组零增量覆盖，徒增起服开销）。

/// 经 oneshot router 驱动 /mcp 三步会话（initialize →
/// notifications/initialized → tools/call），返回 tools/call 的（SSE）
/// 响应体文本——步骤序列与 [`mcp_tools_call`]（真起 run() 的 reqwest
/// 形态）同源；会话态存于 router 共享的 StreamableHttpService 内，跨
/// oneshot 克隆保持（`mcp_http_mount_initialize_and_delete` 先例）。
async fn mcp_oneshot_tools_call(
    app: &axum::Router,
    name: &str,
    arguments: serde_json::Value,
) -> String {
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "t", "version": "0"}
        }
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .body(Body::from(init.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "initialize 应 200");
    let sid = resp
        .headers()
        .get("mcp-session-id")
        .expect("initialize 应下发 mcp-session-id")
        .to_str()
        .unwrap()
        .to_string();
    for body in [
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
        .to_string(),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT, "application/json, text/event-stream")
                    .header("mcp-session-id", &sid)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            resp.status().is_success(),
            "MCP 会话步骤失败：{}",
            resp.status()
        );
        let text = body_string(resp.into_body()).await;
        if text.contains("\"result\"") {
            return text;
        }
    }
    unreachable!("tools/call 恒有 result 响应")
}

/// 从列表响应 JSON 里按 id 取条目（缺行 panic 带上下文）。
fn listed<'a>(v: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    v.as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id)
        .unwrap_or_else(|| panic!("列表应含 {id}：{v}"))
}

#[tokio::test]
async fn archived_visibility_reachability_split_serve_face() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // active + archived 各一（唯一关键字互不干扰；archived 经 REST 状态机
    // 构造——pending → active → archived，现场既有惯例）
    let vis_id = add_memory_id(
        &app,
        r#"{"type":"episodic","body":"归档钉死 alpha 可见条目正文"}"#,
    )
    .await;
    let arch_id = add_memory_id(
        &app,
        r#"{"type":"episodic","body":"归档钉死 beta 归档条目正文"}"#,
    )
    .await;
    for id in [&vis_id, &arch_id] {
        let resp = req_json(
            &app,
            "POST",
            &format!("/api/memories/{id}/status"),
            r#"{"status":"active","reason":"M42 钉死：先批准"}"#,
            Some("human:hjx"),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
    // 归档前双可见（证明 beta 行已入索引可检索——归档后 0 命中才可归因于
    // 可见性翻转，而非从未入索引）
    for kw in ["alpha", "beta"] {
        let resp = get(&app, &format!("/api/search?q={kw}")).await;
        assert_eq!(
            json_body(resp).await["hits"].as_array().unwrap().len(),
            1,
            "归档前 {kw} 应各 1 命中"
        );
    }
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{arch_id}/status"),
        r#"{"status":"archived","reason":"M42 钉死：升格同轮归档"}"#,
        Some("human:hjx"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["status"], "archived");

    // ① 检索面：archived 永不命中（alpha 对照照常命中——检索本身活着）
    let resp = get(&app, "/api/search?q=beta").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        json_body(resp).await["hits"].as_array().unwrap().is_empty(),
        "archived 行不得命中检索（可见性半边）"
    );
    let resp = get(&app, "/api/search?q=alpha").await;
    assert_eq!(json_body(resp).await["hits"].as_array().unwrap().len(), 1);

    // ② 审核列表（R-M2-1）：不按检索可见性过滤——archived 行在场、status
    // 如实；可见性过滤是消费方显式参数
    let resp = get(&app, "/api/memories").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(listed(&v, &vis_id)["status"], "active");
    assert_eq!(
        listed(&v, &arch_id)["status"],
        "archived",
        "审核列表不按检索可见性过滤（R-M2-1：archived/conflict 也要能列出）"
    );
    // 消费形态一（watch/gen 拉取）：status=active → 恰好只剩可见行
    let resp = get(&app, "/api/memories?status=active").await;
    let v = json_body(resp).await;
    let ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![vis_id.as_str()],
        "status=active 消费形态不含 archived"
    );
    // 消费形态二（审计圈定）：status=archived → 恰好圈出归档行
    let resp = get(&app, "/api/memories?status=archived").await;
    let v = json_body(resp).await;
    let ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![arch_id.as_str()], "archived 是列表一等可过滤状态");

    // ③ 按 id 可达（R-M34-2 溯源半边——M34 终审 Minor-1 的钉死主体）
    let resp = get(&app, &format!("/api/memories/{arch_id}")).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "archived 按 id get 放行（溯源通道分离——未来善意 status 滤在此必红）"
    );
    let v = json_body(resp).await;
    assert_eq!(v["id"], arch_id.as_str());
    assert_eq!(v["status"], "archived", "状态如实透出");

    // ④ MCP 面 memory_get 同样可达（同 router 的 /mcp 挂载 + DirectBackend）
    let body =
        mcp_oneshot_tools_call(&app, "memory_get", serde_json::json!({ "id": arch_id })).await;
    assert!(
        body.contains(&arch_id) && body.contains("归档条目正文"),
        "memory_get 应取回 archived 原件（R-M34-2）：{body}"
    );
    assert!(body.contains("archived"), "memory_get 状态如实：{body}");
}

// ---- M47 T3（spec 2026-11-24 实体图谱）：/api/search 的 graph_hits additive 块 ----

/// graph_hits wire 三态 + scope 语义：disabled 键不出现（响应形状零漂移）/
/// enabled 无匹配不出现 / enabled 有匹配出现且五字段形态对；team scope
/// （R-M47-5 恒空图）、前缀星、无 scope 均不出现；explain=1 分支同附。
#[tokio::test]
async fn search_graph_hits_wire_three_states() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 语料：active 记忆 + lingtai→依赖→postgresql 关系（溯源 = 该记忆）
    let mem = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "lingtai 的存储依赖 postgresql。".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let a = lt
        .store
        .upsert_entity("lingtai", "personal:hjx", None)
        .await
        .unwrap();
    let b = lt
        .store
        .upsert_entity("postgresql", "personal:hjx", None)
        .await
        .unwrap();
    lt.store
        .insert_relation(&a, &b, "依赖", &mem.id, "personal:hjx")
        .await
        .unwrap();

    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
        "personal:hjx",
        "default",
        None,
    ));
    let app = build_router(AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });

    // 态一：disabled（缺省）——图在库中键也不出现（响应形状零漂移）
    let resp = get(&app, "/api/search?q=postgresql&scope=personal:hjx").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("graph_hits").is_none(), "disabled 键不出现：{v}");

    // 态二：enabled 无匹配——键不出现
    lt.set_entity_graph_query(true, 1);
    let resp = get(
        &app,
        "/api/search?q=zzz%E4%B8%8D%E5%8C%B9%E9%85%8D&scope=personal:hjx",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("graph_hits").is_none(), "enabled 无匹配键不出现：{v}");

    // 态三：enabled 有匹配——键出现，五字段线性化形态
    let resp = get(&app, "/api/search?q=PostgreSQL&scope=personal:hjx").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let gh = v["graph_hits"].as_array().expect("有匹配键出现");
    assert_eq!(gh.len(), 1, "{v}");
    assert_eq!(gh[0]["src_name"], "lingtai");
    assert_eq!(gh[0]["predicate"], "依赖");
    assert_eq!(gh[0]["dst_name"], "postgresql");
    assert_eq!(gh[0]["source_memory_id"], mem.id);
    assert_eq!(gh[0]["src_status"], "active");

    // scope 语义：无 scope（跨库无锚）/ 前缀星（多 scope 扩面递延）/
    // team scope（R-M47-5 恒空图）→ 键不出现
    for uri in [
        "/api/search?q=postgresql",
        "/api/search?q=postgresql&scope=personal%3Ahjx%2A",
        "/api/search?q=lingtai&scope=team%3Aeng",
    ] {
        let resp = get(&app, uri).await;
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        let v = json_body(resp).await;
        assert!(
            v.get("graph_hits").is_none(),
            "无锚/team/前缀星不出键（{uri}）：{v}"
        );
    }

    // explain=1 分支同附（additive 键在两响应分支一致）
    let resp = get(
        &app,
        "/api/search?q=postgresql&scope=personal:hjx&explain=1",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        v["graph_hits"].as_array().expect("explain 分支同附").len(),
        1,
        "{v}"
    );

    // hops 语义（wire 面）：配置 hops=2 时链式子图扩一跳
    let m2 = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "postgresql 又被 pgbouncer 前置代理。".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let c = lt
        .store
        .upsert_entity("pgbouncer", "personal:hjx", None)
        .await
        .unwrap();
    lt.store
        .insert_relation(&b, &c, "被代理", &m2.id, "personal:hjx")
        .await
        .unwrap();
    let resp = get(&app, "/api/search?q=lingtai&scope=personal:hjx").await;
    let v = json_body(resp).await;
    assert_eq!(
        v["graph_hits"].as_array().unwrap().len(),
        1,
        "hops=1 只取 lingtai 的直接边"
    );
    lt.set_entity_graph_query(true, 2);
    let resp = get(&app, "/api/search?q=lingtai&scope=personal:hjx").await;
    let v = json_body(resp).await;
    let gh = v["graph_hits"].as_array().unwrap();
    assert_eq!(gh.len(), 2, "hops=2 追加一跳（postgresql→pgbouncer）：{v}");
    assert!(gh.iter().any(|h| h["dst_name"] == "pgbouncer"));
}

// ---- M91 T5（控制器裁定：T4 审查 Minor-1 收口）：/api/search 的 transcript_hits additive 块 ----

/// transcript_hits wire 三态 + plain 渲染（对齐 M47
/// `search_graph_hits_wire_three_states` 先例）：disabled（缺省）键不
/// 出现（响应形状零漂移）/ enabled 无匹配不出现 / enabled 有匹配出现
/// 且形态对（snippet = timeannot 渲染产物；`adjacent_w > 0` 时邻段随附
/// ——`adjacent` 键在场、不占 top_k 名额、score 恒 0）；explain=1 分支
/// 同附（additive 键两响应分支一致）。M91 T8c（R-M91-15）第四态：
/// `transcript_render = plain` 时主段与邻段 snippet 均裸 content 三剥。
#[tokio::test]
async fn search_transcript_hits_wire_three_states() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 语料：一会话三段（s-w002 唯一命中查询词，±1 邻段 w001/w003）
    for (sid, content) in [
        ("s-w001", "讨论了蓝绿发布的前置检查清单"),
        ("s-w002", "执行切换动作并观察流量"),
        ("s-w003", "发布完成后回顾指标"),
    ] {
        let rec = lt
            .store
            .upsert_transcript_tristate_timed(
                &NewTranscript {
                    owner: "default".into(),
                    machine: "mac1".into(),
                    project: "p".into(),
                    session_id: sid.into(),
                    agent: "claude-code".into(),
                    content: content.into(),
                    untrusted: false,
                },
                None,
            )
            .await
            .unwrap()
            .record;
        lt.search.transcript_index_add(&rec).unwrap();
    }

    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
        "personal:hjx",
        "default",
        None,
    ));
    let app = build_router(AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });

    // 态一：显式关（③ 后缺省 true——「关」形态改显式 false：语料在场
    // 键也不出现）
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: false,
        ..lt.search_tuning()
    });
    let resp = get(&app, "/api/search?q=%E6%89%A7%E8%A1%8C%E5%88%87%E6%8D%A2").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("transcript_hits").is_none(), "显式关键不出现：{v}");

    // 态二：开 + 无匹配——键不出现（transcript_enabled 已在态一显式
    // 翻回 true 之前的缺省，此处补显式）
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    let resp = get(&app, "/api/search?q=zzz%E4%B8%8D%E5%8C%B9%E9%85%8D").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(
        v.get("transcript_hits").is_none(),
        "enabled 无匹配键不出现：{v}"
    );

    // 态三：enabled 有匹配——键出现；adjacent_w > 0 邻段随附
    lt.apply_search_tuning(SearchTuning {
        adjacent_w: 1,
        ..lt.search_tuning()
    });
    let resp = get(&app, "/api/search?q=%E6%89%A7%E8%A1%8C%E5%88%87%E6%8D%A2").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let th = v["transcript_hits"].as_array().expect("有匹配键出现");
    assert_eq!(th.len(), 1, "{v}");
    assert_eq!(th[0]["session_id"], "s-w002");
    assert_eq!(th[0]["agent"], "claude-code");
    assert!(
        th[0]["snippet"]
            .as_str()
            .unwrap()
            .starts_with("<past_conversation index=\"1\">["),
        "snippet = timeannot 渲染产物：{v}"
    );
    let adj = th[0]["adjacent"].as_array().expect("邻段随附在场");
    let got: Vec<&str> = adj
        .iter()
        .map(|a| a["session_id"].as_str().unwrap())
        .collect();
    assert_eq!(got, vec!["s-w001", "s-w003"], "±1 邻段按 w 升序：{v}");
    assert_eq!(adj[0]["score"], 0.0, "邻段 score 恒 0：{v}");
    assert!(
        adj[0]["snippet"]
            .as_str()
            .unwrap()
            .starts_with("<past_conversation index=\"1\">["),
        "邻段渲染 index 沿主段序号：{v}"
    );

    // explain=1 分支同附（additive 键在两响应分支一致）
    let resp = get(
        &app,
        "/api/search?q=%E6%89%A7%E8%A1%8C%E5%88%87%E6%8D%A2&explain=1",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let th = v["transcript_hits"].as_array().expect("explain 分支同附");
    assert_eq!(th.len(), 1, "{v}");
    assert_eq!(
        th[0]["adjacent"]
            .as_array()
            .expect("explain 分支邻段同附")
            .len(),
        2,
        "{v}"
    );

    // 态四（M91 T8c，R-M91-15）：transcript_render = plain——snippet 裸
    // content 三剥（无框架标签/无日期前缀/无相对标注；主段与邻段同剥，
    // 键在场性与邻段随附不受渲染模式影响）
    lt.apply_search_tuning(SearchTuning {
        transcript_render: lingtai_search::timeannot::TranscriptRender::Plain,
        ..lt.search_tuning()
    });
    let resp = get(&app, "/api/search?q=%E6%89%A7%E8%A1%8C%E5%88%87%E6%8D%A2").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let th = v["transcript_hits"].as_array().expect("plain 不改键在场性");
    assert_eq!(th.len(), 1, "{v}");
    let snip = th[0]["snippet"].as_str().unwrap();
    assert_eq!(snip, "执行切换动作并观察流量", "裸 content 原样：{v}");
    assert!(!snip.contains("<past_conversation"), "剥一：无框架标签");
    assert!(!snip.contains('['), "剥二：无日期前缀（无任何括注）");
    assert!(!snip.contains("[i.e."), "剥三：无相对时间标注");
    let adj = th[0]["adjacent"].as_array().expect("邻段随附不受模式影响");
    assert_eq!(
        adj[0]["snippet"].as_str().unwrap(),
        "讨论了蓝绿发布的前置检查清单",
        "邻段同剥（裸 content）：{v}"
    );
}

/// M47 终审 A-1：graph_hits 存储抖动 **fail-open**——坏库态注入（第二
/// rusqlite 连接 `DROP TABLE entities`，`count` 先例的跨连接直改库形态）
/// 后 `search_graph_hits` 的 `entities_for` 恒 Err（真实 SQL 失败根因
/// "no such table"），而主检索面（tantivy 召回 + hits 逐 id 回填
/// get_memory）不触该表。断言三联：主检索 200 且 hits 在场（未消费该
/// 块的调用方零损失）、graph_hits 键缺席（丢块 = 空集同形）、warn 痕迹
/// 可 grep（计数面，`{e:#}` 因果链尾根因在场）。对照组（注入前键在场）
/// 锚 setup 真出块，防非锚定空集假绿。
#[tokio::test]
async fn search_graph_hits_storage_error_fails_open() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 语料：active 记忆 + lingtai→依赖→postgresql（溯源 = 该记忆）
    let mem = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "lingtai 的存储依赖 postgresql。".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let a = lt
        .store
        .upsert_entity("lingtai", "personal:hjx", None)
        .await
        .unwrap();
    let b = lt
        .store
        .upsert_entity("postgresql", "personal:hjx", None)
        .await
        .unwrap();
    lt.store
        .insert_relation(&a, &b, "依赖", &mem.id, "personal:hjx")
        .await
        .unwrap();
    lt.set_entity_graph_query(true, 1);

    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
        "personal:hjx",
        "default",
        None,
    ));
    let app = build_router(AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });

    // 对照组：库完好时键在场（锚定 setup 真出块）
    let resp = get(&app, "/api/search?q=postgresql&scope=personal:hjx").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(
        v["graph_hits"].as_array().is_some(),
        "对照组：注入前 graph_hits 在场：{v}"
    );

    // 坏库态注入：实体表消失（存储抖动的坏库形态）——graph 面必 Err，
    // 主检索面不触该表
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    conn.execute("DROP TABLE entities", []).unwrap();
    drop(conn);

    // warn 捕获：线程局部默认 subscriber（oneshot 在本线程 poll，handler
    // 内 warn 必经捕获面——`capture_llm_log` 的 SharedBuf 先例；不装
    // 全局，免全套件并行串扰）
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::dispatcher::set_default(&tracing::Dispatch::new(sub));

    let resp = get(&app, "/api/search?q=postgresql&scope=personal:hjx").await;
    assert_eq!(resp.status(), StatusCode::OK, "存储抖动只丢块不 500");
    let v = json_body(resp).await;
    assert!(
        v["hits"].as_array().is_some_and(|h| !h.is_empty()),
        "主检索命中不受图面拖垮：{v}"
    );
    assert!(
        v.get("graph_hits").is_none(),
        "存储错丢块（键缺席，与空集同形）：{v}"
    );
    let out = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        out.contains("graph_hits"),
        "warn 可 grep（块名计数面）：{out}"
    );
    assert!(out.contains("WARN"), "级别为 WARN：{out}");
    assert!(
        out.contains("no such table"),
        "{{e:#}} 因果链尾根因在场：{out}"
    );
}

// ---- M68（T-7）：per-user 限流——固定窗/429+头/两 token 隔离/无鉴权透
// ---- 过/缺省零漂移锚/mcp 覆盖（spec §3；R-M68-1..5） ----

/// M68 e2e 夹具：生产形态 DB 双源身份（bootstrap 超管 + users 表，与
/// `common::authed_test_app` 同构）+ 限流器入参化（`per_min = 0` → None，
/// 零漂移锚形态）。`bootstrap = None` = 无鉴权直通（`build_router`）。
/// 返回 app 与同源 `Arc<Lingtai>`（两 token 隔离用例建二号用户走 API 面）。
fn rate_limited_app(
    dir: &Path,
    per_min: u64,
    bootstrap: Option<&str>,
) -> (axum::Router, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let stack = (per_min > 0).then(|| {
        Arc::new(lingtai_server::rate_limit::RateLimitStack::new(
            Some(Arc::new(lingtai_server::rate_limit::RateLimiter::new(
                per_min,
            ))),
            None,
        ))
    });
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: stack,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    match bootstrap {
        Some(t) => {
            let ids = lingtai_server::auth::AuthIdentities::db_backed(
                Some(t.to_string()),
                Arc::clone(&lt),
            );
            (
                lingtai_server::build_router_with_identities(state, Some(ids)),
                lt,
            )
        }
        None => (build_router(state), lt),
    }
}

/// 带 Bearer 头的 GET（限流键 = token 指纹——请求必须呈递 token）。
async fn get_bearer(app: &axum::Router, uri: &str, token: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 2/min：前两请求放行且恒挂 Limit/Remaining 两头（R-M68-5 可观测性），
/// 第三请求 429 + Retry-After（窗剩余秒）+ Remaining: 0。
#[tokio::test]
async fn rate_limit_denies_third_request_with_headers() {
    let dir = DataDir::new();
    let (app, _lt) = rate_limited_app(dir.path(), 2, Some("m68-tok-a"));

    // 前两请求：200 + 两头（余量递减 1 → 0）
    for expect_remaining in ["1", "0"] {
        let resp = get_bearer(&app, "/api/search?q=x", "m68-tok-a").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("x-ratelimit-limit")
                .and_then(|v| v.to_str().ok()),
            Some("2"),
            "启用时恒挂 X-RateLimit-Limit（R-M68-5）"
        );
        assert_eq!(
            resp.headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok()),
            Some(expect_remaining)
        );
    }

    // 第三请求：429 + Retry-After（窗剩余秒 1..=60）+ Remaining: 0
    let resp = get_bearer(&app, "/api/search?q=x", "m68-tok-a").await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after = resp
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .expect("429 应带 Retry-After");
    let retry_after: u64 = retry_after.parse().expect("Retry-After 应为秒整数");
    assert!(
        (1..=60).contains(&retry_after),
        "Retry-After 应为窗剩余秒（1..=60）：{retry_after}"
    );
    assert_eq!(
        resp.headers()
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    assert_eq!(
        resp.headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok()),
        Some("0")
    );
}

/// 两 token 隔离（R-M68-2 键 = token 指纹）：二号用户打满配额只拒自己，
/// bootstrap 计数不受牵连。
#[tokio::test]
async fn rate_limit_keys_isolate_tokens() {
    let dir = DataDir::new();
    let (app, _lt) = rate_limited_app(dir.path(), 2, Some("m68-bootstrap"));

    // bootstrap 建二号用户（生产同一条链路；bootstrap 本键计 1 次）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/users")
                .header(header::AUTHORIZATION, "Bearer m68-bootstrap")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"username":"m68alice","is_admin":false}"#.to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED, "bootstrap 建号应 201");
    let v = json_body(resp).await;
    let tok_b = v["token"].as_str().expect("建号响应应含 token").to_string();

    // tok_b 打满 2/min → 第三次 429
    for _ in 0..2 {
        let resp = get_bearer(&app, "/api/search?q=x", &tok_b).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
    let resp = get_bearer(&app, "/api/search?q=x", &tok_b).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS, "tok_b 应被限");

    // bootstrap 才计 1 次（建号）——隔离，仍放行
    let resp = get_bearer(&app, "/api/search?q=x", "m68-bootstrap").await;
    assert_eq!(resp.status(), StatusCode::OK, "他键耗尽不应牵连 bootstrap");
}

/// 无鉴权态（限流器在场但请求无 token）：恒放行、不计数不挂头
/// （R-M68-2：无键可分纯透传——控制器裁定）。
#[tokio::test]
async fn rate_limit_no_token_passes_through_without_headers() {
    let dir = DataDir::new();
    let (app, _lt) = rate_limited_app(dir.path(), 1, None);

    // 配额 1 也拦不住：无 token 请求超限次数全放行、零限流头
    for _ in 0..3 {
        let resp = get(&app, "/api/search?q=x").await;
        assert_eq!(resp.status(), StatusCode::OK, "无 token 恒放行");
        assert!(
            resp.headers().get("x-ratelimit-limit").is_none(),
            "无键透传不挂 X-RateLimit-Limit"
        );
        assert!(
            resp.headers().get("x-ratelimit-remaining").is_none(),
            "无键透传不挂 X-RateLimit-Remaining"
        );
        assert!(
            resp.headers().get(header::RETRY_AFTER).is_none(),
            "无键透传不挂 Retry-After"
        );
    }
}

/// 缺省零漂移锚（R-M68-3）：`rate_limit_per_min = 0` → 不挂层——带 token
/// 连打也零 429 零头（既有行为逐字节不变的显式锚点）。
#[tokio::test]
async fn rate_limit_default_off_zero_drift() {
    let dir = DataDir::new();
    let (app, _lt) = rate_limited_app(dir.path(), 0, Some("m68-tok-z"));

    for _ in 0..3 {
        let resp = get_bearer(&app, "/api/search?q=x", "m68-tok-z").await;
        assert_eq!(resp.status(), StatusCode::OK, "缺省关：恒放行");
        assert!(
            resp.headers().get("x-ratelimit-limit").is_none(),
            "缺省关：零限流头"
        );
        assert!(resp.headers().get(header::RETRY_AFTER).is_none());
    }
}

/// /mcp 同层覆盖（R-M68-4）：HTTP 层 429——前两请求穿到 MCP 服务（非
/// 429 即证未拦），第三请求中间件直拒 429 + Retry-After（wire 零变化，
/// 传输层防护）。
#[tokio::test]
async fn rate_limit_covers_mcp_endpoint() {
    let dir = DataDir::new();
    let (app, _lt) = rate_limited_app(dir.path(), 2, Some("m68-tok-m"));

    async fn post_mcp(app: &axum::Router) -> axum::http::Response<Body> {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::AUTHORIZATION, "Bearer m68-tok-m")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT, "application/json, text/event-stream")
                    .body(Body::from(
                        serde_json::json!({
                            "jsonrpc": "2.0", "id": 1, "method": "initialize",
                            "params": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": {},
                                "clientInfo": {"name": "m68-rate-limit-test", "version": "0"}
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    // 前两请求：穿到 MCP 服务（应答 initialize，非 429）+ 恒挂两头
    for expect_remaining in ["1", "0"] {
        let resp = post_mcp(&app).await;
        assert_ne!(
            resp.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "配额内不应拦 MCP"
        );
        assert_eq!(
            resp.headers()
                .get("x-ratelimit-limit")
                .and_then(|v| v.to_str().ok()),
            Some("2")
        );
        assert_eq!(
            resp.headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok()),
            Some(expect_remaining)
        );
    }

    // 第三请求：429 + Retry-After（HTTP 层传输防护，wire 不动）
    let resp = post_mcp(&app).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp.headers().get(header::RETRY_AFTER).is_some());
    assert_eq!(
        resp.headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok()),
        Some("0")
    );
}

// ---- M101 C5：认证失败节流事件 + anon per-IP 限流 ----

/// anon 限流夹具（`per_token` 恒关）：仅 anon per-IP 启用的鉴权 app。
fn anon_limited_app(
    dir: &Path,
    anon_per_min: u64,
    bootstrap: &str,
) -> (axum::Router, Arc<Lingtai>) {
    anon_limited_app_with(dir, anon_per_min, bootstrap, &[])
}

/// [`anon_limited_app`] 的受信代理形态：`trusted` = `[server]
/// trusted_proxies` 的取值（空 = 缺省形态，不读转发头）。
fn anon_limited_app_with(
    dir: &Path,
    anon_per_min: u64,
    bootstrap: &str,
    trusted: &[&str],
) -> (axum::Router, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let stack = (anon_per_min > 0).then(|| {
        let proxies = trusted
            .iter()
            .map(|raw| lingtai_server::rate_limit::Cidr::parse(raw).unwrap())
            .collect();
        Arc::new(
            lingtai_server::rate_limit::RateLimitStack::new(
                None,
                Some(Arc::new(lingtai_server::rate_limit::RateLimiter::new(
                    anon_per_min,
                ))),
            )
            .with_trusted_proxies(proxies),
        )
    });
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: stack,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let ids = lingtai_server::auth::AuthIdentities::db_backed(
        Some(bootstrap.to_string()),
        Arc::clone(&lt),
    );
    (
        lingtai_server::build_router_with_identities(state, Some(ids)),
        lt,
    )
}

/// 注入 ConnectInfo extension 的无凭据 GET（anon IP 键数据源——生产
/// `into_make_service_with_connect_info` 注入同款 extension）；`ip` 给
/// `[u8; 4]` 或 `std::net::IpAddr`（IPv6 对端）。
async fn get_anon_ip(
    app: &axum::Router,
    uri: &str,
    ip: impl Into<std::net::IpAddr>,
) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .extension(axum::extract::ConnectInfo(std::net::SocketAddr::new(
                    ip.into(),
                    40000,
                )))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 认证失败节流事件（M101 C5）：同无效 token 连打 3 次——窗内恰 1 条
/// `user.login_failed`（count=1、actor=anonymous、指纹不可逆推）；
/// stats `auth.invalid_token_5m` = 3（含未落事件的重复）；纯缺凭据
/// 401 不落事件。
#[tokio::test]
async fn invalid_token_401_throttles_login_failed_event() {
    let dir = DataDir::new();
    let (app, lt) = rate_limited_app(dir.path(), 0, Some("m101-bootstrap"));
    for _ in 0..3 {
        let resp = get_bearer(&app, "/api/stats", "totally-wrong-token").await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    let evs = lt
        .store
        .list_events_by_kind("user.login_failed", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "5 分钟窗内同指纹最多 1 条事件");
    assert_eq!(evs[0].actor, "anonymous");
    assert_eq!(evs[0].payload["reason"], "invalid_token");
    assert_eq!(evs[0].payload["count"], 1);
    let fp = evs[0].payload["token_fingerprint"].as_str().unwrap();
    assert_eq!(fp.len(), 16, "指纹 = sha256 前 16 hex");
    assert!(!fp.contains("totally-wrong-token"), "不可逆推原文");
    // stats auth 段直读（节流器内存计数——含未落事件的重复失败）
    let resp = get_bearer(&app, "/api/stats", "m101-bootstrap").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["auth"]["invalid_token_5m"], 3);
    assert_eq!(v["auth"]["anon_throttled"], 0);
    // 纯缺凭据 401 不落事件（无 actor 键可记，只归 anon 面）
    let resp = get(&app, "/api/stats").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let evs = lt
        .store
        .list_events_by_kind("user.login_failed", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "缺凭据 401 不落事件");
}

/// anon per-IP 限流（M101 C5）：无凭据 /api 连打——第 1 个过（401 认证
/// 拒，anon 配额已计）、第 2 个 429 + Retry-After（防爆破比认证更早）；
/// 有凭据请求不受 anon 影响（per-token 关）；UI 静态面无凭据透传不
/// 429；stats `auth.anon_throttled` 计数。
#[tokio::test]
async fn anon_ip_rate_limit_429_token_exempt_and_ui_passthrough() {
    let dir = DataDir::new();
    let (app, _lt) = anon_limited_app(dir.path(), 1, "m101-bootstrap");
    // 第 1 个无凭据 /api 请求：anon 配额 1 消费，auth_mw 401
    let resp = get_anon_ip(&app, "/api/stats", [10, 0, 0, 7]).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    // 第 2 个同 IP：anon 429（比认证更早拦）
    let resp = get_anon_ip(&app, "/api/stats", [10, 0, 0, 7]).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp.headers().get(header::RETRY_AFTER).is_some());
    // 异 IP 独立计数
    let resp = get_anon_ip(&app, "/api/stats", [10, 0, 0, 8]).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "异 IP 新配额");
    // 有凭据请求透传 anon 面（401 是认证失败，不是 429——per-token 关）
    let resp = get_bearer(&app, "/api/stats", "m101-bootstrap").await;
    assert_eq!(resp.status(), StatusCode::OK, "有效 token 不受 anon 限流");
    // UI 静态面前缀不在 anon 范围（无凭据透传——正常浏览行为）
    let resp = get_anon_ip(&app, "/login", [10, 0, 0, 7]).await;
    assert_ne!(
        resp.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "/login 不在 anon 限流范围"
    );
    // stats auth.anon_throttled = 1
    let resp = get_bearer(&app, "/api/stats", "m101-bootstrap").await;
    let v = json_body(resp).await;
    assert_eq!(v["auth"]["anon_throttled"], 1);
}

/// [`get_anon_ip`] 的带转发头形态（反代转发的请求形状）：`xff` 每项一条
/// `X-Forwarded-For` 头行。
async fn get_anon_fwd(
    app: &axum::Router,
    uri: &str,
    ip: impl Into<std::net::IpAddr>,
    xff: &[&str],
) -> axum::http::Response<Body> {
    let mut b = Request::builder()
        .uri(uri)
        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::new(
            ip.into(),
            40000,
        )));
    for line in xff {
        b = b.header("x-forwarded-for", *line);
    }
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// 反代后按真实客户端计（`[server] trusted_proxies`）：对端在受信网段内
/// → 按 `X-Forwarded-For` 里的客户端各算配额——不再全挤在代理的那一个
/// 窗里（此前一个客户端就能把所有人的登录 / OAuth 打到 429）；对端不在
/// 受信网段 → 转发头一律不读（直连伪造无效）；受信代理没带转发头 →
/// 退回按代理计。
#[tokio::test]
async fn anon_ip_rate_limit_uses_forwarded_for_behind_trusted_proxy() {
    let dir = DataDir::new();
    let (app, _lt) = anon_limited_app_with(
        dir.path(),
        1,
        "m101-bootstrap",
        &["127.0.0.1", "10.0.0.0/8"],
    );
    // 代理（127.0.0.1，受信）转发的客户端 A：第 2 次 429
    let a = get_anon_fwd(&app, "/api/stats", [127, 0, 0, 1], &["198.51.100.1"]).await;
    assert_eq!(a.status(), StatusCode::UNAUTHORIZED);
    let a2 = get_anon_fwd(&app, "/api/stats", [127, 0, 0, 1], &["198.51.100.1"]).await;
    assert_eq!(a2.status(), StatusCode::TOO_MANY_REQUESTS, "同一客户端打满");
    // 另一客户端经同一代理：新配额
    let b = get_anon_fwd(&app, "/api/stats", [127, 0, 0, 1], &["198.51.100.2"]).await;
    assert_eq!(
        b.status(),
        StatusCode::UNAUTHORIZED,
        "另一客户端不被 A 拖累"
    );
    // 多级代理：最右是受信内层代理；客户端自填的左侧条目不采信
    let c = get_anon_fwd(
        &app,
        "/api/stats",
        [10, 0, 0, 9],
        &["1.2.3.4, 198.51.100.2, 10.0.0.5"],
    )
    .await;
    assert_eq!(
        c.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "落在真实客户端 198.51.100.2（配额已用完），不是自填的 1.2.3.4"
    );
    // 直连伪造：对端不在受信网段，头不读——换头也换不出新配额
    let d1 = get_anon_fwd(&app, "/api/stats", [203, 0, 113, 50], &["198.51.100.200"]).await;
    assert_eq!(d1.status(), StatusCode::UNAUTHORIZED);
    let d2 = get_anon_fwd(&app, "/api/stats", [203, 0, 113, 50], &["198.51.100.201"]).await;
    assert_eq!(d2.status(), StatusCode::TOO_MANY_REQUESTS, "直连换头无效");
    // 受信代理没带转发头：退回按代理计
    let e = get_anon_fwd(&app, "/api/stats", [127, 0, 0, 2], &[]).await;
    assert_eq!(e.status(), StatusCode::UNAUTHORIZED);
    let e2 = get_anon_fwd(&app, "/api/stats", [127, 0, 0, 2], &[]).await;
    assert_eq!(e2.status(), StatusCode::TOO_MANY_REQUESTS);
}

/// 代理把追加的地址写成另一条 `X-Forwarded-For` 头行（不并入同一行）：
/// 多条头行当一行读——客户端自填的第一行不采信，换自填行换不出新配额。
#[tokio::test]
async fn anon_ip_rate_limit_reads_forwarded_for_lines_as_one() {
    let dir = DataDir::new();
    let (app, _lt) = anon_limited_app_with(dir.path(), 1, "m101-bootstrap", &["127.0.0.1"]);
    let first = get_anon_fwd(
        &app,
        "/api/stats",
        [127, 0, 0, 1],
        &["9.9.9.1", "198.51.100.1"],
    )
    .await;
    assert_eq!(first.status(), StatusCode::UNAUTHORIZED);
    let again = get_anon_fwd(
        &app,
        "/api/stats",
        [127, 0, 0, 1],
        &["9.9.9.2", "198.51.100.1"],
    )
    .await;
    assert_eq!(
        again.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "计的是代理追加的那个地址，不是自填的第一行"
    );
    let other = get_anon_fwd(
        &app,
        "/api/stats",
        [127, 0, 0, 1],
        &["9.9.9.1", "198.51.100.2"],
    )
    .await;
    assert_eq!(
        other.status(),
        StatusCode::UNAUTHORIZED,
        "别的客户端不受牵连"
    );
}

/// IPv6 按 /64 计：同一个 /64 里的地址共用配额（一个终端至少握有整个
/// /64，逐地址计数等于没限）；别的 /64 不受牵连。
#[tokio::test]
async fn anon_ip_rate_limit_counts_ipv6_per_prefix() {
    let dir = DataDir::new();
    let (app, _lt) = anon_limited_app(dir.path(), 1, "m101-bootstrap");
    let peer = |raw: &str| std::net::IpAddr::V6(raw.parse().unwrap());
    let a = get_anon_ip(&app, "/api/stats", peer("2001:db8::1")).await;
    assert_eq!(a.status(), StatusCode::UNAUTHORIZED);
    let b = get_anon_ip(&app, "/api/stats", peer("2001:db8::ffff:1")).await;
    assert_eq!(
        b.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "同 /64 内轮换地址换不出新配额"
    );
    let c = get_anon_ip(&app, "/api/stats", peer("2001:db8:0:1::1")).await;
    assert_eq!(c.status(), StatusCode::UNAUTHORIZED, "别的 /64 新配额");
}

/// anon 限流缺省关零漂移（M101 C5）：anon_per_min = 0 → 无凭据连打全
/// 401（认证拒）零 429。
#[tokio::test]
async fn anon_rate_limit_default_off_zero_drift() {
    let dir = DataDir::new();
    let (app, _lt) = anon_limited_app(dir.path(), 0, "m101-bootstrap");
    for _ in 0..3 {
        let resp = get_anon_ip(&app, "/api/stats", [10, 0, 0, 9]).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "缺省关：恒 401");
        assert!(resp.headers().get(header::RETRY_AFTER).is_none());
    }
}

/// Bearer token 的 PATCH（JSON body）。
async fn patch_bearer_json(
    app: &axum::Router,
    token: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// /api/me 自助面（M101 C3）：本人 token 元数据（无 token 值面）+
/// 档案自编辑（终态回读 + 审计 actor=本人）+ 鉴权关闭态 401（身份
/// 绑定面无身份即无语义）。
#[tokio::test]
async fn me_endpoints_serve_token_owner_only() {
    let dir = DataDir::new();
    let (app, lt) = rate_limited_app(dir.path(), 0, Some("m101-bootstrap"));
    // 超管建号（一次性明文 token）
    let resp = bearer_json(
        &app,
        "m101-bootstrap",
        "/api/users",
        r#"{"username": "alice", "is_admin": false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let alice_token = json_body(resp).await["token"].as_str().unwrap().to_string();

    // PATCH 本人档案：200 + 终态回读
    let resp = patch_bearer_json(
        &app,
        &alice_token,
        "/api/me/profile",
        r#"{"display_name": "Alice", "email": "alice@example.io"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["display_name"], "Alice");
    assert_eq!(v["email"], "alice@example.io");
    // GET 回读现值一致
    let resp = bearer_get(&app, &alice_token, "/api/me/profile").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["username"], "alice");
    assert_eq!(v["display_name"], "Alice");
    // additive is_super：普通用户 false（is_admin=false）
    assert_eq!(v["is_super"], false);
    // 有档案行的账号：has_profile 键恒在且为 true
    assert_eq!(v["has_profile"], true);
    // 超管 true 臂用 DB 超管（bootstrap 身份无档案行，其 has_profile=false
    // 形态由 me_profile_answers_rowless_identity_without_auth_failure 锁）
    let resp = bearer_json(
        &app,
        "m101-bootstrap",
        "/api/users",
        r#"{"username": "root", "is_admin": true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let root_token = json_body(resp).await["token"].as_str().unwrap().to_string();
    let resp = bearer_get(&app, &root_token, "/api/me/profile").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["is_super"], true);
    assert_eq!(v["has_profile"], true);
    // token 元数据：本人 200、无 token 值/hash 键
    let resp = bearer_get(&app, &alice_token, "/api/me/tokens").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let raw = body_string(resp.into_body()).await;
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(v.as_array().unwrap().iter().all(|row| row["id"].is_i64()
        && row["label"].is_string()
        && row["created_at"].is_string()
        && row.get("token_hash").is_none()));
    assert!(!raw.contains(&alice_token), "明文 token 不出现在元数据面");
    // 审计：user.profile_updated 一条、actor = human:alice（本人 vs
    // 超管面 actor 字段天然区分）
    let evs = lt
        .store
        .list_events_by_kind("user.profile_updated", 10)
        .await
        .unwrap();
    let mine: Vec<_> = evs
        .iter()
        .filter(|e| e.payload["username"] == "alice")
        .collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].actor, "human:alice");
    // 鉴权关闭（build_router 无 identities）：无身份可解析 → 401
    let bare = lingtai_server::build_router(AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend: Arc::new(DirectBackend::with_defaults(Arc::clone(&lt))),
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });
    let resp = get(&bare, "/api/me/tokens").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let resp = req_json(
        &bare,
        "PATCH",
        "/api/me/profile",
        r#"{"display_name": "X"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let resp = get(&bare, "/api/me/profile").await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "无身份 → 恒 401（无档案行的 200 不外溢到无身份）"
    );
}

/// `/api/me/profile` 自省语义：有效凭据恒 200——bootstrap 超管是 users 表外
/// 的配置身份（保留名 `default` 恒无档案行），答 `has_profile: false`；PATCH
/// 无档案行 → 404 零审计；整段往返不落 `user.login_failed`。
#[tokio::test]
async fn me_profile_answers_rowless_identity_without_auth_failure() {
    let dir = DataDir::new();
    let (app, lt) = rate_limited_app(dir.path(), 0, Some("m101-bootstrap"));

    // bootstrap：200 + has_profile=false（档案列全 null，is_super 取认证态）
    let resp = bearer_get(&app, "m101-bootstrap", "/api/me/profile").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["has_profile"], false);
    assert_eq!(v["username"], "default");
    assert_eq!(v["is_super"], true);
    for k in ["display_name", "email", "created_at", "disabled_at"] {
        assert!(v[k].is_null(), "{k} 应为 null：{}", v[k]);
    }

    // PATCH：没有档案行 → 404（不是 401——身份有效，只是无可编辑对象）
    let resp = patch_bearer_json(
        &app,
        "m101-bootstrap",
        "/api/me/profile",
        r#"{"display_name": "X"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 零审计：profile_updated（写入没发生）与 login_failed（token 有效）都不落
    for kind in ["user.profile_updated", "user.login_failed"] {
        let evs = lt.store.list_events_by_kind(kind, 10).await.unwrap();
        assert!(evs.is_empty(), "{kind} 不应落事件，实得 {} 条", evs.len());
    }
    // stats auth 段同步为零（节流器内存计数）
    let resp = bearer_get(&app, "m101-bootstrap", "/api/stats").await;
    assert_eq!(json_body(resp).await["auth"]["invalid_token_5m"], 0);

    // 有 users 行的账号：同一键恒在且为 true
    let resp = bearer_json(
        &app,
        "m101-bootstrap",
        "/api/users",
        r#"{"username": "alice", "is_admin": false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let alice_token = json_body(resp).await["token"].as_str().unwrap().to_string();
    let resp = bearer_get(&app, &alice_token, "/api/me/profile").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["has_profile"], true);
}

/// veto 落款链路 e2e（M101 A5-3/T3 联动）：conflict 行经 REST status
/// 恢复（reason="veto:review"）——单点事件 memories.approved reason 带
/// veto: 前缀 → stats invalidation.vetoed 可扫；版本链快照同款落款。
#[tokio::test]
async fn conflict_restore_with_veto_reason_feeds_stats_vetoed() {
    let dir = DataDir::new();
    let lt_state = test_state(dir.path());
    let lt = Arc::clone(&lt_state.lt);
    let app = build_router(lt_state);
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "veto 链路锚正文（超语义最短长度）".into(),
            confidence: 0.6,
            status: MemoryStatus::Conflict,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{}/status", m.id),
        r#"{"status": "active", "reason": "veto:review"}"#,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // 事件面：memories.approved 一条、reason veto: 前缀
    let evs = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORIES_APPROVED, 10)
        .await
        .unwrap();
    let hit: Vec<_> = evs
        .iter()
        .filter(|e| e.payload["memory_id"] == m.id)
        .collect();
    assert_eq!(hit.len(), 1, "set_status 单点事件恰一条");
    assert_eq!(hit[0].payload["reason"], "veto:review");
    // stats 面：invalidation.vetoed = 1
    let resp = get(&app, "/api/stats").await;
    let v = json_body(resp).await;
    assert_eq!(v["invalidation"]["vetoed"], 1);
}

// ---- M99（R4-B2）：tags 多值过滤 ----

/// M99 tags seed：三行锚点正文同串（BM25 必命中），tags 两行 rust
/// 一行 python、type 两 semantic 一 episodic（AND 组合用）。
async fn seed_m99_tags(lt: &Arc<Lingtai>) -> Vec<String> {
    let mut ids = Vec::new();
    for (i, tags, type_) in [
        (0, vec!["rust".to_string()], MemoryType::Semantic),
        (
            1,
            vec!["rust".to_string(), "lingtai".to_string()],
            MemoryType::Semantic,
        ),
        (2, vec!["python".to_string()], MemoryType::Episodic),
    ]
    .into_iter()
    {
        let m = lt
            .add(NewMemory {
                type_,
                scope: "team:a".to_string(),
                title: Some(format!("tags 标题{i}")),
                body: "tags 过滤锚 正文互异编号".to_string(),
                confidence: 0.9,
                status: MemoryStatus::Active,
                tags,
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        ids.push(m.id);
    }
    ids
}

/// M99（R4-B2）：`/api/search?tags=` 多值过滤——列表内 OR（行 tags
/// 数组任一命中，精确等值）、跨字段 AND（tags × type）、空段 400、
/// 超 64 段 400、无参数零漂移。
#[tokio::test]
async fn search_tags_multi_value_filter() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m99_tags(&st.lt).await;
    let app = build_router(st);

    // 基线锚（无 tags 参数零漂移）：3 条全命中
    let resp = get(&app, "/api/search?q=tags%20%E8%BF%87%E6%BB%A4%E9%94%9A").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 3, "{body:?}");

    // 单值：tags=rust → 2 条
    let resp = get(
        &app,
        "/api/search?q=tags%20%E8%BF%87%E6%BB%A4%E9%94%9A&tags=rust",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 2, "{body:?}");

    // 多值 OR：tags=rust,python → 3 条（任一命中）
    let resp = get(
        &app,
        "/api/search?q=tags%20%E8%BF%87%E6%BB%A4%E9%94%9A&tags=rust%2Cpython",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 3, "{body:?}");

    // 无命中空集
    let resp = get(
        &app,
        "/api/search?q=tags%20%E8%BF%87%E6%BB%A4%E9%94%9A&tags=missing",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 0, "{body:?}");

    // 跨字段 AND：tags=python × type=semantic → 0（python 行是 episodic）
    let resp = get(
        &app,
        "/api/search?q=tags%20%E8%BF%87%E6%BB%A4%E9%94%9A&tags=python&type=semantic",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["hits"].as_array().unwrap().len(), 0, "{body:?}");

    // 空段 400（严格式——沿 type 同款）
    let resp = get(
        &app,
        "/api/search?q=tags%20%E8%BF%87%E6%BB%A4%E9%94%9A&tags=rust%2C",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 超 64 段 400
    let many = (0..65)
        .map(|i| format!("t{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let resp = get(
        &app,
        &format!("/api/search?q=tags%20%E8%BF%87%E6%BB%A4%E9%94%9A&tags={many}"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// M99（R4-B2）：`/api/memories?tags=` 列表过滤——同参数同语义
///（SQL 下推），分页窗口在过滤后行集上取。
#[tokio::test]
async fn list_tags_multi_value_filter() {
    let dir = DataDir::new();
    let st = test_state(dir.path());
    seed_m99_tags(&st.lt).await;
    let app = build_router(st);

    // 单值：tags=rust → 2 条
    let resp = get(&app, "/api/memories?tags=rust").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body.as_array().unwrap().len(), 2, "{body:?}");

    // 多值 OR → 3 条
    let resp = get(&app, "/api/memories?tags=rust%2Cpython").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body.as_array().unwrap().len(), 3, "{body:?}");

    // 跨字段 AND：tags=rust × type=episodic → 0
    let resp = get(&app, "/api/memories?tags=rust&type=episodic").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body.as_array().unwrap().len(), 0, "{body:?}");

    // 空段 400
    let resp = get(&app, "/api/memories?tags=%2Crust").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 分页正确性：tags=rust 过滤集 2 条，limit=1 offset=1 → 恰 1 条
    // 且 ≠ 第一页行（过滤后窗口取，不是全量集窗口）
    let resp = get(&app, "/api/memories?tags=rust&limit=1&offset=0").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let first = json_body(resp).await;
    assert_eq!(first.as_array().unwrap().len(), 1, "{first:?}");
    let resp = get(&app, "/api/memories?tags=rust&limit=1&offset=1").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let second = json_body(resp).await;
    assert_eq!(second.as_array().unwrap().len(), 1, "{second:?}");
    assert_ne!(
        first.as_array().unwrap()[0]["id"],
        second.as_array().unwrap()[0]["id"],
        "分页窗口在过滤后行集上取"
    );
}

/// 写入面置信度不采信客户端自报值：REST add 带 `confidence=0.99` 落库
/// 仍取缺省 0.5（无判定器形态；判定器行为见 lingtai-mcp tests/judge.rs）。
#[tokio::test]
async fn rest_add_ignores_client_confidence() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"episodic","body":"自报置信度的写入面演示","confidence":0.99}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(
        json_body(resp).await["confidence"].as_f64(),
        Some(0.5),
        "客户端自报置信度不采信"
    );
}

/// M113/R7-I②③ 列表分页元数据与排序键：X-Total-Count 恒回（窗口
/// 元数据 = 过滤后行集大小，与页内行数解耦——limit 小于 total 时头
/// 值不变）；`?order=` 白名单五序生效（confidence 阶梯序断言；缺省
/// modified_at 零漂移）；非法值 400（与 type/status 同款严格式）。
#[tokio::test]
async fn list_memories_endpoint_order_and_total_count_header() {
    let dir = DataDir::new();
    let state = test_state(dir.path());
    let lt = std::sync::Arc::clone(&state.lt);
    let app = build_router(state);
    // 置信度阶梯三行：经底账直落（写入面的置信度由服务端判定——客户端
    // 自报值不采信，REST add 无法再定阶梯；下面单独锁定这一点）
    for (i, conf) in [0.1, 0.9, 0.5].into_iter().enumerate() {
        lt.store
            .add_memory(&lingtai_types::model::NewMemory {
                type_: lingtai_types::model::MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: None,
                body: format!("排序演示{i}"),
                confidence: conf,
                status: lingtai_types::model::MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
    }
    // X-Total-Count 恒回 = 3；limit=1 窗口行数 1 但头值仍 3
    let resp = get(&app, "/api/memories").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let total = resp
        .headers()
        .get("x-total-count")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    assert_eq!(total, Some(3), "X-Total-Count = 过滤后行集大小");
    let resp = get(&app, "/api/memories?limit=1").await;
    assert_eq!(json_body(resp).await.as_array().unwrap().len(), 1);
    let resp = get(&app, "/api/memories?limit=1");
    let resp = resp.await;
    assert_eq!(
        resp.headers()
            .get("x-total-count")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok()),
        Some(3),
        "头值与窗口行数解耦"
    );

    // order 白名单：confidence 降序首行 0.9、升序首行 0.1；缺省面可用
    for (q, expect_first) in [("confidence", "0.9"), ("confidence_asc", "0.1")] {
        let resp = get(&app, &format!("/api/memories?order={q}")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = json_body(resp).await;
        assert_eq!(
            v.as_array().unwrap()[0]["confidence"]
                .as_f64()
                .unwrap()
                .to_string(),
            expect_first,
            "order={q} 首行"
        );
    }
    // created_at_asc / created_at / 缺省均 200（阶梯语料时序断言由
    // store 双后端用例承担——serve 面只锁白名单通路与形状）
    for q in ["created_at", "created_at_asc", "modified_at"] {
        let resp = get(&app, &format!("/api/memories?order={q}")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(json_body(resp).await.as_array().unwrap().len(), 3);
    }
    // 非法值 400
    let resp = get(&app, "/api/memories?order=bogus").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

/// M113/R7-I① scope 筛选 facet：从可见数据取 facet（超管/无鉴权
/// 全可见面 = 库内全部去重 scope 字典序）；空库诚实空集。
#[tokio::test]
async fn scope_facets_endpoint_dedup_sorted() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    // 空库 → 空清单（下拉首帧形态）
    let resp = get(&app, "/api/scope-facets").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        json_body(resp).await["scopes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // 三 scope 语料（同 scope 重复行验证去重）
    for (body, scope) in [
        ("facet 甲", "personal:hjx"),
        ("facet 乙", "team:eng"),
        ("facet 丙", "team:eng"),
        ("facet 丁", "team:ops"),
    ] {
        let resp = post_json(
            &app,
            "/api/memories",
            &format!(r#"{{"type":"episodic","body":"{body}","scope":"{scope}"}}"#),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
    }
    let resp = get(&app, "/api/scope-facets").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let scopes: Vec<String> = json_body(resp).await["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        scopes,
        vec![
            "personal:hjx".to_string(),
            "team:eng".to_string(),
            "team:ops".to_string()
        ],
        "去重 + 字典序"
    );
}

/// 回滚落的 `memories.rolled_back` 事件在四个读面可达——
/// 审计浏览给全量 payload、事件路由只出 id 键（版本号与状态不出路由面）、
/// 种类目录有两语标题、审计白名单回显。
#[tokio::test]
async fn rollback_event_reaches_audit_events_route_and_kind_catalog() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let id = add_memory_id(
        &app,
        r#"{"type":"episodic","body":"回滚审计事件的夹具正文内容"}"#,
    )
    .await;
    // → active → archived（v1 = 建行时的 pending 行，v2 = 归档前的 active 快照）
    for st in ["active", "archived"] {
        let resp = req_json(
            &app,
            "POST",
            &format!("/api/memories/{id}/status"),
            &format!(r#"{{"status":"{st}"}}"#),
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK, "→ {st}");
    }
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/rollback/2"),
        "",
        Some("human:reviewer"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "回滚成功");
    let full = serde_json::json!({
        "memory_id": id,
        "version_no": 2,
        "from_status": "archived",
        "to_status": "active",
    });

    // 审计浏览：全量 payload 四键 + actor；kinds 回显含回滚 kind
    let resp = get(&app, "/api/audit?kind=memories.rolled_back").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "回滚 kind 在审计白名单里（不是 400）"
    );
    let v = json_body(resp).await;
    let evs = v["events"].as_array().expect("events 数组");
    assert_eq!(evs.len(), 1, "恰一条回滚事件：{v}");
    assert_eq!(evs[0]["kind"], serde_json::json!("memories.rolled_back"));
    assert_eq!(evs[0]["actor"], serde_json::json!("human:reviewer"));
    assert_eq!(evs[0]["payload"], full, "审计页给全量 payload");
    assert!(
        v["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k == "memories.rolled_back"),
        "审计白名单回显含回滚 kind：{}",
        v["kinds"]
    );

    // 事件路由：出回滚 kind；payload 只剩 memory_id
    let v = json_body(get(&app, "/api/events").await).await;
    let ev = v["events"]
        .as_array()
        .expect("events 数组")
        .iter()
        .find(|e| e["kind"] == "memories.rolled_back")
        .expect("事件路由出回滚事件");
    assert_eq!(
        ev["payload"],
        serde_json::json!({ "memory_id": id }),
        "路由面只出 id 键——版本号与状态不出"
    );

    // 种类目录：memories 域 + 两语标题
    let v = json_body(get(&app, "/api/events/kinds").await).await;
    let k = v["kinds"]
        .as_array()
        .expect("kinds 数组")
        .iter()
        .find(|k| k["kind"] == "memories.rolled_back")
        .expect("目录含回滚 kind");
    assert_eq!(k["domain"], serde_json::json!("memories"));
    assert_eq!(k["zh"], serde_json::json!("记忆已回滚"));
    assert_eq!(k["en"], serde_json::json!("Memory rolled back"));
}
