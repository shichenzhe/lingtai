//! `/api/l0`（L0 会话摘要，M13-TB，spec §12.9-2）行为测试：三态
//! （reader+ 已认证门 / `[gen] l0 = false` 404 / LLM 失败 503）、
//! 指纹缓存（命中不触 LLM——wiremock 计数；同会话重捕获变指纹触发重算）、
//! 输入侧 redact（请求体只见 [REDACTED:*]）与产出侧 redact + 行数钳制、
//! 零 transcripts 空摘要形态与不足 N 全量返回。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::Lingtai;
use lingtai_core::llm::{ChatCfg, ChatClient};
use lingtai_core::model::NewTranscript;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::auth::AuthIdentities;
use lingtai_serve::l0::{GenState, L0_SYSTEM_PROMPT};
use lingtai_serve::{AppState, build_router, build_router_with_identities};
use serde_json::json;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 测试数据目录守卫（serve.rs 同款：tantivy 异步收尾会让一次性
/// remove_dir_all 撞 ENOTEMPTY——小步重试清理）。
struct DataDir {
    inner: Option<tempfile::TempDir>,
}

impl DataDir {
    fn new() -> DataDir {
        DataDir {
            inner: Some(tempfile::tempdir().unwrap()),
        }
    }

    fn path(&self) -> &Path {
        self.inner.as_ref().unwrap().path()
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let p = self.inner.take().unwrap().keep();
        for attempt in 0..40 {
            match std::fs::remove_dir_all(&p) {
                Ok(()) => return,
                Err(e) if attempt == 39 => {
                    eprintln!("DataDir 清理 40 次重试后仍失败（{e}）：{p:?}")
                }
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

/// 起组装态（gen 运行态可注入——缺省 = 开 + 8 会话 + 15 行 + 无 chat）。
fn state_with(dir: &Path, gen_state: GenState) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    });
    AppState {
        lt,
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: gen_state,
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
        },
    }
}

/// 假 chat：`/chat/completions` 恒回 `content`（200）。
async fn chat_returning(content: &str) -> (MockServer, Arc<ChatClient>) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": content}}]
        })))
        .mount(&server)
        .await;
    let chat = Arc::new(
        ChatClient::new(&ChatCfg {
            base_url: server.uri(),
            model: "test-chat-model".into(),
            api_key: None,
        })
        .unwrap(),
    );
    (server, chat)
}

async fn upsert(lt: &Lingtai, machine: &str, session: &str, content: &str) {
    lt.store
        .upsert_transcript(&NewTranscript {
            owner: "default".into(),
            machine: machine.into(),
            project: "lingtai".into(),
            session_id: session.into(),
            agent: "claude-code".into(),
            content: content.into(),
        })
        .await
        .unwrap();
    // at 由存储层生成：间隔 3ms 保证 at 降序的确定性（纳秒/微秒精度下
    // 连续写入可能同拍）
    std::thread::sleep(Duration::from_millis(3));
}

async fn get_l0(app: &axum::Router, bearer: Option<&str>) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().uri("/api/l0");
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

/// 核心链路：新鲜计算（输入侧 redact → 请求体只见 [REDACTED:*]；system
/// prompt 常量 + 行数注入）→ 指纹命中不触 LLM（wiremock 计数不变）→
/// 同会话重捕获变指纹触发重算。
#[tokio::test]
async fn l0_fresh_compute_redacts_input_and_caches_until_recapture() {
    let data = DataDir::new();
    let (server, chat) = chat_returning("第一行：迁移方案敲定。\n第二行：回滚脚本就绪。").await;
    let gen_state = GenState {
        chat: Some(chat),
        ..GenState::default()
    };
    let st = state_with(data.path(), gen_state);
    upsert(
        &st.lt,
        "mac-1",
        "s-1",
        r#"敲定用 pnpm；顺手记了 API key：sk-ant-api03-abcdef0123456789wxyz"#,
    )
    .await;
    upsert(&st.lt, "mac-1", "s-2", "讨论了备份策略，快照间隔 5 分钟。").await;
    let app = build_router(st.clone());

    // 第一次：新鲜计算
    let (status, body) = get_l0(&app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["summary"],
        "第一行：迁移方案敲定。\n第二行：回滚脚本就绪。"
    );
    assert_eq!(body["sessions"], 2, "{body}");
    assert_eq!(body["cached"], false, "{body}");
    assert!(
        body["generated_at"].as_str().unwrap().starts_with("20"),
        "generated_at 应 RFC3339：{body}"
    );

    // 请求形状：恰 1 次 LLM 调用；system = 常量（行数注入后）；user 载荷
    // 输入侧已脱敏（只见 [REDACTED:api_key]，无原始密钥）
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1, "首次计算恰一次 LLM 调用");
    let rb: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(
        rb["messages"][0]["content"].as_str(),
        Some(L0_SYSTEM_PROMPT.replace("{LINES}", "15").as_str()),
        "system prompt = 常量 + l0_lines 注入"
    );
    let user = serde_json::from_str::<serde_json::Value>(
        rb["messages"][1]["content"].as_str().expect("user 载荷"),
    )
    .expect("user 载荷应为 {\"sessions\":[...]} JSON");
    let user_str = user.to_string();
    assert!(
        user_str.contains("[REDACTED:api_key]"),
        "输入侧必过滤：{user_str}"
    );
    assert!(
        !user_str.contains("sk-ant-api03"),
        "原始密钥不得外送：{user_str}"
    );
    assert!(
        user_str.contains("s-1") && user_str.contains("s-2"),
        "两会话都在载荷"
    );

    // 第二次：指纹命中 → 缓存回放，零 LLM 调用
    let (status, body2) = get_l0(&app, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body2["cached"], true, "{body2}");
    assert_eq!(body2["summary"], body["summary"], "缓存载荷原样回放");
    assert_eq!(
        body2["generated_at"], body["generated_at"],
        "命中回放缓存的生成时间"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "指纹命中不得触 LLM"
    );

    // 同会话重捕获（DELETE+INSERT：换 id/content）→ 指纹变 → 重算
    upsert(&st.lt, "mac-1", "s-1", "重捕获后的新内容：改用 bun 了。").await;
    let (status, body3) = get_l0(&app, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body3["cached"], false, "重捕获后指纹变 → 重算：{body3}");
    assert_eq!(body3["sessions"], 2, "仍是两个会话组");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        2,
        "重算恰再触发一次 LLM"
    );
}

/// `[gen] l0 = false` → 404（R-M13-6：配置性关停 = 能力不存在）。
#[tokio::test]
async fn l0_disabled_returns_404() {
    let data = DataDir::new();
    let gen_state = GenState {
        l0: false,
        ..GenState::default()
    };
    let st = state_with(data.path(), gen_state);
    upsert(&st.lt, "mac-1", "s-1", "有 transcripts 也不影响 404 判定").await;
    let app = build_router(st);
    let (status, body) = get_l0(&app, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("disabled"),
        "{body}"
    );
}

/// 零 transcripts：200 空摘要形态（sessions=0 + summary 空串 + cached
/// false），不触 LLM（chat 在位也零调用）；`/api/*` 头层照挂。
#[tokio::test]
async fn l0_empty_transcripts_returns_empty_form_without_llm() {
    let data = DataDir::new();
    let (server, chat) = chat_returning("不应被调用").await;
    let gen_state = GenState {
        chat: Some(chat),
        ..GenState::default()
    };
    let st = state_with(data.path(), gen_state);
    let app = build_router(st);
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/l0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get("x-lingtai-storage").unwrap(),
        "sqlite",
        "/api/* 头层照挂"
    );
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["summary"], "", "{body}");
    assert_eq!(body["sessions"], 0, "{body}");
    assert_eq!(body["cached"], false, "{body}");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        0,
        "空态不触 LLM"
    );
}

/// 不足 N 会话：返回现有全部（窗口 8、实有 3 → sessions=3，载荷含全部）。
#[tokio::test]
async fn l0_insufficient_sessions_returns_all_present() {
    let data = DataDir::new();
    let (server, chat) = chat_returning("三会话摘要。").await;
    let gen_state = GenState {
        chat: Some(chat),
        ..GenState::default()
    };
    let st = state_with(data.path(), gen_state);
    for i in 0..3 {
        upsert(
            &st.lt,
            "mac-1",
            &format!("s-{i}"),
            &format!("会话 {i} 的内容。"),
        )
        .await;
    }
    let app = build_router(st);
    let (status, body) = get_l0(&app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sessions"], 3, "不足 N 全量返回：{body}");
    let reqs = server.received_requests().await.unwrap();
    let rb: serde_json::Value = reqs[0].body_json().unwrap();
    let user = rb["messages"][1]["content"].as_str().unwrap();
    for i in 0..3 {
        assert!(
            user.contains(&format!("s-{i}")),
            "会话 s-{i} 应在载荷：{user}"
        );
    }
}

/// LLM 失败如实 503（R-M13-5）：HTTP 5xx、以及 chat 未配置（有
/// transcripts 时）两路。
#[tokio::test]
async fn l0_llm_failure_returns_503() {
    let data = DataDir::new();
    // chat 未配置（缺省 GenState）+ transcripts 在场 → 503
    {
        let st = state_with(data.path(), GenState::default());
        upsert(&st.lt, "mac-1", "s-1", "有一段会话内容。").await;
        let app = build_router(st);
        let (status, body) = get_l0(&app, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("llm.chat not configured"),
            "{body}"
        );
    } // app/st 在此 drop：tantivy 索引锁释放，同目录可重开

    // chat 在位但 LLM 5xx → 503
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream down"))
        .mount(&server)
        .await;
    let gen_state = GenState {
        chat: Some(Arc::new(
            ChatClient::new(&ChatCfg {
                base_url: server.uri(),
                model: "test-chat-model".into(),
                api_key: None,
            })
            .unwrap(),
        )),
        ..GenState::default()
    };
    let st2 = state_with(data.path(), gen_state);
    let app2 = build_router(st2);
    let (status, body) = get_l0(&app2, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("llm call failed"),
        "{body}"
    );
    // 失败轮不落缓存：重试仍是 503（无缓存命中路径）
    let (status, _) = get_l0(&app2, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// 产出侧双重过滤 + 行数服务端钳制：LLM 回显密钥 → 响应只见
/// [REDACTED:*]；20 行产出 → 钳到 l0_lines=15 行（缓存也存钳后值）。
#[tokio::test]
async fn l0_output_redacted_and_clamped_to_lines() {
    let data = DataDir::new();
    let mut twenty = String::new();
    for i in 1..=20 {
        twenty.push_str(&format!("第 {i} 行要点。\n"));
    }
    let raw = format!("回显密钥 sk-ant-api03-zzzzzzzzzzzzzzzz9999\n{twenty}");
    let (server, chat) = chat_returning(raw.trim_end()).await;
    let gen_state = GenState {
        chat: Some(chat),
        ..GenState::default()
    };
    let st = state_with(data.path(), gen_state);
    upsert(&st.lt, "mac-1", "s-1", "会话内容一行。").await;
    let app = build_router(st);
    let (status, body) = get_l0(&app, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let summary = body["summary"].as_str().unwrap();
    let line_count = summary.lines().count();
    assert_eq!(line_count, 15, "20 行产出钳到 l0_lines=15：{summary}");
    assert!(
        summary.contains("[REDACTED:api_key]"),
        "产出侧第二道网：{summary}"
    );
    assert!(
        !summary.contains("sk-ant-api03"),
        "回显密钥不得外泄：{summary}"
    );
    assert!(summary.starts_with("回显密钥"), "首行保留：{summary}");
    // 缓存同样存钳后+脱敏值
    let (_, body2) = get_l0(&app, None).await;
    assert_eq!(body2["summary"], body["summary"], "命中回放同值");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// 授权面 = 已认证全局门（reader+，stats 同款）：多用户模式下未认证
/// 401；普通用户 token（reader）可读。
/// M15 夹具迁移：身份走 `db_backed` + bootstrap 超管经 `POST /api/users`
/// 建号（旧 `multi` 静态表退役）。
#[tokio::test]
async fn l0_requires_authentication_reader_plus() {
    let data = DataDir::new();
    let st = state_with(data.path(), GenState::default());
    let lt = Arc::clone(&st.lt);
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-l0-bootstrap".into()),
            lt,
        )),
    );
    // 建号取 reader token（bootstrap 超管走 POST /api/users——生产链路）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/users")
                .header("authorization", "Bearer tok-l0-bootstrap")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"alice"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED, "bootstrap 建号应 201");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let tok: String = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // 未认证 → 401（中间件；不进处理器）
    let (status, _) = get_l0(&app, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // reader token → 200（空库空摘要形态——reader+ 全局门）
    let (status, body) = get_l0(&app, Some(&tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sessions"], 0, "{body}");
}
