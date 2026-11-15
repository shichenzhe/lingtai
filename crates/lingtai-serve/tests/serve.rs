//! lingtai-serve 集成测试（TDD Step 1，先于实现）：oneshot 驱动真实 router，
//! 断言 REST/UI/MCP 挂载/备份循环的真实行为；tempdir 作 data_dir。

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_core::Lingtai;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::backup::backup_loop;
use lingtai_serve::{AppState, ServeConfig, build_router};
use tower::ServiceExt;

fn test_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    });
    AppState {
        lt,
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
        },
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
    let dir = tempfile::tempdir().unwrap();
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

#[tokio::test]
async fn capture_transcript_lands_in_table() {
    let dir = tempfile::tempdir().unwrap();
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

#[tokio::test]
async fn capture_transcript_upserts_per_session() {
    // M2-2：同 (machine, session_id) 重传全量 → 服务端 upsert，只留最新一行
    let dir = tempfile::tempdir().unwrap();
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
    assert_eq!(count(dir.path(), "transcripts"), 1, "同会话重传不得产生第二行");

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

#[tokio::test]
async fn index_view_endpoint_caps_lines() {
    let dir = tempfile::tempdir().unwrap();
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
async fn ui_pages_render_and_escape() {
    let dir = tempfile::tempdir().unwrap();
    let app = build_router(test_state(dir.path()));

    // 预置一条含 <script> 的记忆（title 也带恶意标签）
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"episodic","title":"<img src=x onerror=alert(2)>",
            "body":"包含 <script>alert(1)</script> 的正文演示"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let dto: serde_json::Value =
        serde_json::from_str(&body_string(resp.into_body()).await).unwrap();
    let id = dto["id"].as_str().unwrap().to_string();

    // 首页：GET / 带 <form method="get" action="/">
    let resp = get(&app, "/").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp.into_body()).await;
    assert!(page.contains("<form method=\"get\" action=\"/\">"));

    // 搜索页（q=演示）：snippet 的 <b> 保留、其余标签一律转义
    let resp = get(&app, "/?q=%E6%BC%94%E7%A4%BA").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp.into_body()).await;
    assert!(page.contains("<b>演示</b>"), "snippet 高亮 <b> 应保留");
    assert!(!page.contains("<script>"), "未转义 script 不得出现");
    assert!(!page.contains("<img src=x"), "未转义 title 标签不得出现");

    // 详情页：body/title 均以转义形式出现
    let resp = get(&app, &format!("/memories/{id}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp.into_body()).await;
    assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(page.contains("&lt;img src=x onerror=alert(2)&gt;"));
    assert!(!page.contains("<script>"));
    assert!(
        !page.contains("<img src=x"),
        "h1 里的未转义 title 标签不得出现"
    );
    assert!(page.contains("<pre")); // body 以 <pre> 呈现

    // 详情 404
    let resp = get(&app, "/memories/01BBBBBBBBBBBBBBBBBBBBBBBB").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn backup_loop_keeps_most_recent() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let task = tokio::spawn(backup_loop(lt, 1, 2)); // 1s 间隔，只保留 2 份

    let backups = dir.path().join("backups");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen: std::collections::HashSet<String> = Default::default();
    while seen.len() < 3 && Instant::now() < deadline {
        if let Ok(rd) = std::fs::read_dir(&backups) {
            for e in rd.flatten() {
                if let Some(n) = e.file_name().to_str() {
                    if n.starts_with("lingtai-") && n.ends_with(".db") {
                        seen.insert(n.to_string());
                    }
                }
            }
        }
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
    let dir = tempfile::tempdir().unwrap();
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
    let cfg: ServeConfig = toml::from_str(
        "[llm.chat]\nbase_url = \"http://x/v1\"\nmodel = \"m\"\n",
    )
    .unwrap();
    assert!(cfg.llm.chat.is_some());
    assert_eq!(cfg.llm.embedding, None);
}

/// 捕获 tracing 输出的共享缓冲（MakeWriter）。
#[derive(Clone)]
struct SharedBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for SharedBuf {
    type Writer = SharedBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// 以线程局部默认 subscriber 跑一次能力日志，返回捕获到的输出。
fn capture_llm_log(cfg: &ServeConfig) -> String {
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    tracing::dispatcher::with_default(&tracing::Dispatch::new(sub), || {
        lingtai_serve::log_llm_capabilities(cfg);
    });
    String::from_utf8(buf.0.lock().unwrap().clone()).unwrap()
}

fn llm_cfg(chat: bool, embedding: bool) -> ServeConfig {
    let mut cfg = ServeConfig::default();
    if chat {
        cfg.llm.chat = Some(lingtai_core::llm::ChatCfg {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5:14b".into(),
            api_key: None,
        });
    }
    if embedding {
        cfg.llm.embedding = Some(lingtai_core::llm::EmbedCfg {
            base_url: "http://127.0.0.1:11435/v1".into(),
            model: "bge-m3".into(),
            api_key: None,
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
    assert!(out.contains("dream 将跳过：未配置 llm.chat"), "{out}");
    assert!(out.contains("向量召回关闭：未配置 llm.embedding"), "{out}");
    assert!(!out.contains("ready"), "{out}");
}
