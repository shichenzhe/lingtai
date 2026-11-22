//! `/api/transcripts/{id}`（M31 Task 2，spec §A4-1）行为测试：`:id` 双语义
//! 七形态——本人行 exact（行 id 直读）/ 他人行 404（与无行同义，不区分
//! 不泄漏）/ 新格式指针哈希匹配 exact / 哈希不等 changed（当前内容 +
//! pointer_hash）/ 无会话行 200+missing（内容键 null——与 404 分层，
//! R-M31-3）/ 指针缺 owner 400（带指引文案）/ max_chars 钳制 [1,24000]
//! （truncated 标记）。owner 门 = M18 身份链口径（token 用户名；未鉴权 /
//! 无鉴权模式恒 "default"）；他人 owner 指针 404（防探测）。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::Lingtai;
use lingtai_core::model::{NewTranscript, TranscriptRecord};
use lingtai_core::tpointer::content_hash16;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::auth::AuthIdentities;
use lingtai_serve::l0::GenState;
use lingtai_serve::{AppState, build_router, build_router_with_identities};
use tower::ServiceExt;

/// 测试数据目录守卫（l0.rs 同款：tantivy 异步收尾会让一次性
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

/// 起组装态（transcripts 端点不依赖 gen 运行态——缺省 GenState 即可）。
fn state_with(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    });
    AppState {
        lt,
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
        },
    }
}

/// 显式 owner 的转录播种（返回落库行——id/at 用于指针构造）；at 由存储层
/// 生成，间隔 3ms 保证多次写入 at 降序的确定性。
async fn upsert_owner(
    lt: &Lingtai,
    owner: &str,
    machine: &str,
    session: &str,
    content: &str,
) -> TranscriptRecord {
    let row = lt
        .store
        .upsert_transcript(&NewTranscript {
            owner: owner.into(),
            machine: machine.into(),
            project: "lingtai".into(),
            session_id: session.into(),
            agent: "claude-code".into(),
            content: content.into(),
        })
        .await
        .unwrap();
    std::thread::sleep(Duration::from_millis(3));
    row
}

/// 经 bootstrap 超管建号取 token（M15 生产链路，l0.rs 同款）。
async fn create_user_token(app: &axum::Router, bootstrap: &str, username: &str) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/users")
                .header("authorization", format!("Bearer {bootstrap}"))
                .header("content-type", "application/json")
                .body(Body::from(format!(r#"{{"username":"{username}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "bootstrap 建号 {username} 应 201"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn get(
    app: &axum::Router,
    uri: &str,
    bearer: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().uri(uri);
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

/// 指针串 → 路径段（`:` 全量 percent-encode——客户端的 URL 编码形；axum
/// Path 提取器负责解码）。
fn enc(pointer: &str) -> String {
    pointer.replace(':', "%3A")
}

/// 形态 1：行 id 直读——本人行（无鉴权态 owner 恒 "default"）→ 200
/// exact，全部元信息键 + 原文；无 owner 参数即合法（行 id 路径不需要）；
/// 无行 id → 404。
#[tokio::test]
async fn transcript_row_id_returns_own_row_exact() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "敲定用 pnpm；回滚脚本在 scripts/rollback.sh。";
    let row = upsert_owner(&st.lt, "default", "mac-1", "s-1", content).await;
    let app = build_router(st);

    let (status, body) = get(&app, &format!("/api/transcripts/{}", row.id), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], row.id, "{body}");
    assert_eq!(body["owner"], "default", "{body}");
    assert_eq!(body["machine"], "mac-1", "{body}");
    assert_eq!(body["project"], "lingtai", "{body}");
    assert_eq!(body["session_id"], "s-1", "{body}");
    assert_eq!(body["agent"], "claude-code", "{body}");
    assert!(
        body["at"].as_str().unwrap().starts_with("20"),
        "at 应 RFC3339：{body}"
    );
    assert_eq!(body["content"], content, "{body}");
    assert_eq!(body["truncated"], false, "{body}");
    assert!(
        body.get("pointer_hash").is_none(),
        "exact 不带 pointer_hash 键：{body}"
    );

    // 无行 id → 404（行 id 路径的资源语义）
    let (status, body) = get(&app, "/api/transcripts/01ZZZZZZZZZZZZZZZZZZZZZZZZ", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// 形态 2：owner 门（M18 身份链口径）——本人行放行（bob 读 bob 行 200
/// exact）；他人行 404（与无行同义，不区分不泄漏）；他人 owner 指针 404
/// （防探测）；以本人 owner 解析指向他人会话的指针 → 200 missing（跨
/// owner 查无行，不串读）；未认证 401（已认证全局门，l0 同款）。
#[tokio::test]
async fn transcript_owner_gate_own_ok_foreign_404() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let bob_row = upsert_owner(&lt, "bob", "mac-1", "bob-s1", "bob 的私有会话原文。").await;
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-bootstrap".into()),
            lt.clone(),
        )),
    );
    let tok_alice = create_user_token(&app, "tok-tr-bootstrap", "alice").await;
    let tok_bob = create_user_token(&app, "tok-tr-bootstrap", "bob").await;

    // bob 读本人行 → 200 exact
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", bob_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["owner"], "bob", "{body}");

    // alice 读 bob 行 → 404（与无行同义）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", bob_row.id),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("not found"),
        "他人行与无行同文案，不区分不泄漏：{body}"
    );

    // alice 携他人 owner 的指针 → 404（防探测：owner 参数必须 == 请求者本人）
    let ptr = format!(
        "lt:t:mac-1:bob-s1:{}",
        content_hash16("bob 的私有会话原文。")
    );
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=bob", enc(&ptr)),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // alice 以本人 owner 解析指向 bob 会话的指针 → 200 missing（跨 owner
    // 查无行，bob 的内容不外泄）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&ptr)),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "missing", "{body}");
    assert_eq!(body["content"], serde_json::Value::Null, "{body}");

    // 未认证 → 401（中间件全局门，不进处理器）
    let (status, _) = get(&app, &format!("/api/transcripts/{}", bob_row.id), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// 形态 3：新格式指针（URL 编码）哈希门控匹配 → 200 exact；旧格式指针
/// （末段 26 位 ULID）同走 `lt:t:` 前缀分径 → exact。
#[tokio::test]
async fn transcript_pointer_hash_match_exact() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "会话原文：统一用 pnpm。";
    let row = upsert_owner(&st.lt, "default", "mac-1", "s-1", content).await;
    let app = build_router(st);

    // 新格式：lt:t:<machine>:<session_id>:<hash16>，?owner= 必带
    let ptr = format!("lt:t:mac-1:s-1:{}", content_hash16(content));
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], row.id, "{body}");
    assert_eq!(body["content"], content, "{body}");
    assert_eq!(body["truncated"], false, "{body}");
    assert!(
        body.get("pointer_hash").is_none(),
        "exact 不带 pointer_hash 键：{body}"
    );

    // 旧格式：lt:t:<machine>:<date>:<row id>——前缀分径进指针路径，回表
    // 直读（owner 门照过，owner=default == 请求者）
    let date = row.at.split('T').next().unwrap_or("");
    let legacy = format!("lt:t:{}:{}:{}", row.machine, date, row.id);
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&legacy)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], row.id, "{body}");
    assert_eq!(body["content"], content, "{body}");
}

/// 形态 4：哈希不等（Growth/Rewrite 后最新行已非编码时原文）→ 200
/// changed：如实返回**当前行内容** + pointer_hash（指针里的旧哈希），
/// 不静默对照（spec §A4-2 展示语义）。
#[tokio::test]
async fn transcript_pointer_hash_mismatch_changed() {
    let data = DataDir::new();
    let st = state_with(data.path());
    upsert_owner(&st.lt, "default", "mac-1", "s-1", "v1 原文").await;
    let v2 = upsert_owner(&st.lt, "default", "mac-1", "s-1", "v2 重写后的更长原文").await;
    let stale_hash = content_hash16("v1 原文");
    let ptr = format!("lt:t:mac-1:s-1:{stale_hash}");
    let app = build_router(st);

    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "changed", "{body}");
    assert_eq!(
        body["content"], "v2 重写后的更长原文",
        "当前内容如实返回：{body}"
    );
    assert_eq!(body["id"], v2.id, "当前行（重捕获后的新 ULID）：{body}");
    assert_eq!(body["pointer_hash"], stale_hash, "附带指针哈希：{body}");
}

/// 形态 5：指针指向无行会话 → **200 + status=missing + 内容键 null**
/// （端点可达、内容缺席——与 404〔行不存在/无权限〕语义分层，R-M31-3）。
#[tokio::test]
async fn transcript_pointer_missing_session_200_missing() {
    let data = DataDir::new();
    let st = state_with(data.path());
    upsert_owner(&st.lt, "default", "mac-1", "s-1", "有行但指针指向别处").await;
    let ptr = format!("lt:t:mac-1:s-none:{}", content_hash16("任意"));
    let app = build_router(st);

    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "missing 是 200 非 404：{body}");
    assert_eq!(body["status"], "missing", "{body}");
    for key in [
        "id",
        "owner",
        "machine",
        "project",
        "session_id",
        "agent",
        "at",
        "content",
    ] {
        assert_eq!(
            body[key],
            serde_json::Value::Null,
            "内容键 {key} 应 null：{body}"
        );
    }
    assert_eq!(body["truncated"], false, "{body}");
    assert!(
        body.get("pointer_hash").is_none(),
        "missing 不带 pointer_hash 键：{body}"
    );
}

/// 形态 6：指针路径缺 owner 参数 → 400 带指引文案（空串同缺）；行 id
/// 路径不需要 owner（形态 1 已证）。
#[tokio::test]
async fn transcript_pointer_requires_owner_param_400() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "一段原文。";
    upsert_owner(&st.lt, "default", "mac-1", "s-1", content).await;
    let ptr = format!("lt:t:mac-1:s-1:{}", content_hash16(content));
    let app = build_router(st);

    // 缺 owner → 400，错误文案指引用法
    let (status, body) = get(&app, &format!("/api/transcripts/{}", enc(&ptr)), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let msg = body["error"].as_str().unwrap();
    assert!(msg.contains("owner"), "指引 owner 参数：{msg}");
    assert!(msg.contains("lt:t:"), "点明指针形态：{msg}");

    // 空串 owner → 400（同为缺）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// 形态 7：max_chars 钳制 [1, 24000]（缺省 24000）——0 → 1、越顶 →
/// 24000、小值生效；截断发生时 truncated=true；行 id 路径同受钳制。
#[tokio::test]
async fn transcript_max_chars_clamps_and_marks_truncated() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "x".repeat(30_000);
    let row = upsert_owner(&st.lt, "default", "mac-1", "s-1", &content).await;
    let ptr = format!("lt:t:mac-1:s-1:{}", content_hash16(&content));
    let app = build_router(st);

    // 缺省 24000：截断 + truncated=true
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(
        body["content"].as_str().unwrap().chars().count(),
        24_000,
        "缺省 24k 上限：{body}"
    );
    assert_eq!(body["truncated"], true, "{body}");

    // 越顶（999999）→ 钳 24000
    let (_, body) = get(
        &app,
        &format!(
            "/api/transcripts/{}?owner=default&max_chars=999999",
            enc(&ptr)
        ),
        None,
    )
    .await;
    assert_eq!(body["content"].as_str().unwrap().chars().count(), 24_000);
    assert_eq!(body["truncated"], true);

    // 小值（10）生效
    let (_, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default&max_chars=10", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(body["content"].as_str().unwrap().chars().count(), 10);
    assert_eq!(body["truncated"], true);

    // 0 → 钳 1
    let (_, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default&max_chars=0", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(
        body["content"].as_str().unwrap().chars().count(),
        1,
        "{body}"
    );
    assert_eq!(body["truncated"], true);

    // 行 id 路径同受钳制
    let (_, body) = get(
        &app,
        &format!("/api/transcripts/{}?max_chars=10", row.id),
        None,
    )
    .await;
    assert_eq!(body["content"].as_str().unwrap().chars().count(), 10);
    assert_eq!(body["truncated"], true);
}
