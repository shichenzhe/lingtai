//! REST 面业务发生时间端到端：save 可选键（归一 201 / 非法 400 / 缺省 = 创建时刻）、
//! PATCH（设值 / 不传保留 / 非法 400）、upsert-by-source（create 设值 / update 保旧与设值
//! / 非法 400）、`since` / `until` 按发生时间过滤（列表与检索两面）；空串算畸形、null 等于缺省。

mod common;

use common::DataDir;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

/// 无鉴权态 AppState（prospective.rs 同款）。
fn state_with(dir: &Path) -> (Arc<Lingtai>, axum::Router) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    let st = AppState {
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
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    (lt, build_router(st))
}

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<String>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::String(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    };
    (status, v)
}

/// 直落一条 active 行（检索面可见——REST save 落 pending，不进缺省命中集）。
async fn seed(lt: &Lingtai, body: &str, occurred_at: Option<&str>) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some("发生时间种子行".into()),
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: occurred_at.map(str::to_string),
        pinned: None,
    })
    .await
    .unwrap()
}

/// 2100-01-01 的 epoch 秒：upsert 的 mtime 仲裁恒不触发 skipped_stale。
const FRESH_MTIME: u64 = 4_102_444_800;

/// `memories` 行数（直读 SQLite 文件——REST save 落 pending，列表面上未必可见）。
fn row_count(dir: &Path) -> i64 {
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    conn.query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))
        .unwrap()
}

/// upsert-by-source 的请求外壳（mtime 取 FRESH_MTIME；source 由调用方给）。
async fn post_upsert_src(
    app: &axum::Router,
    source: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    req(
        app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":{},"mtime":{FRESH_MTIME},{body}}}"#,
            serde_json::json!(source)
        )),
    )
    .await
}

/// upsert-by-source 的请求外壳（source 固定，mtime 取 FRESH_MTIME）。
async fn post_upsert(app: &axum::Router, body: &str) -> (StatusCode, serde_json::Value) {
    post_upsert_src(app, "lt:file:occurred/seed.md", body).await
}

#[tokio::test]
async fn rest_save_occurred_at_normalized_invalid_400_and_default() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"episodic","body":"去年三月上线了网关限流","occurred_at":"2024-03-12T09:00:00+08:00"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(
        v["occurred_at"], "2024-03-12T01:00:00.000000000Z",
        "响应带归一串"
    );
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        row.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "落库归一"
    );

    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"episodic","body":"不带发生时间的普通记忆"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        v["occurred_at"],
        row.created_at.as_str(),
        "缺省带键 = 创建时刻"
    );

    // 空串 / 空白算畸形（400），不是「没给」；null 才等于没给
    let before = row_count(dir.path());
    for raw in ["", "   "] {
        let (s, v) = req(
            &app,
            "POST",
            "/api/memories",
            Some(format!(
                r#"{{"type":"episodic","body":"发生时间传空串的记忆","occurred_at":{}}}"#,
                serde_json::json!(raw)
            )),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "occurred_at = {raw:?}：{v}");
        assert!(v["error"].as_str().unwrap().contains("occurred_at"), "{v}");
    }
    assert_eq!(row_count(dir.path()), before, "空串 / 空白不落行");

    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"episodic","body":"发生时间显式 null 的记忆","occurred_at":null}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(v["occurred_at"], row.created_at, "null = 缺省（创建时刻）");

    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"episodic","body":"发生时间格式错误的记忆","occurred_at":"not-a-date"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let msg = v["error"].as_str().unwrap();
    assert!(
        msg.contains("occurred_at") && msg.contains("RFC3339"),
        "文案含键名与格式指引：{msg}"
    );
}

#[tokio::test]
async fn rest_patch_occurred_at_set_keep_and_invalid() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    let m = seed(&lt, "补丁语义种子行的正文内容", None).await;
    let uri = format!("/api/memories/{}", m.id);

    let (s, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"occurred_at":"2024-03-12T01:00:00Z"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["occurred_at"], "2024-03-12T01:00:00.000000000Z",
        "传 = 归一设值"
    );

    let (s, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"body":"补丁只改正文的更新内容"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["occurred_at"], "2024-03-12T01:00:00.000000000Z",
        "不传保留"
    );

    let (s, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"body":"不应落库的补丁正文内容","occurred_at":"2024-03-12"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("occurred_at"), "{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(row.body, "补丁只改正文的更新内容", "非法补丁整体不落库");
    assert_eq!(row.occurred_at, "2024-03-12T01:00:00.000000000Z");

    // 空串 / 空白：400 且行不动；null：等于不传（保留）
    for raw in ["", "   "] {
        let (s, v) = req(
            &app,
            "PATCH",
            &uri,
            Some(format!(
                r#"{{"body":"不应落库的空串补丁正文","occurred_at":{}}}"#,
                serde_json::json!(raw)
            )),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "occurred_at = {raw:?}：{v}");
    }
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(row.body, "补丁只改正文的更新内容", "空串补丁整体不落库");
    assert_eq!(row.occurred_at, "2024-03-12T01:00:00.000000000Z");

    let (s, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"body":"显式 null 发生时间的补丁正文","occurred_at":null}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["occurred_at"], "2024-03-12T01:00:00.000000000Z",
        "null = 保留"
    );
}

#[tokio::test]
async fn rest_upsert_occurred_at_create_update_and_invalid() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    // create 分支：空串 / 空白算畸形（门面归一）→ 400 且不落行
    let before = row_count(dir.path());
    for raw in ["", "  "] {
        let (s, v) = post_upsert(
            &app,
            &format!(
                r#""body":"不应落库的 upsert 首版正文","occurred_at":{}"#,
                serde_json::json!(raw)
            ),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "occurred_at = {raw:?}：{v}");
        assert!(v["error"].as_str().unwrap().contains("occurred_at"), "{v}");
    }
    assert_eq!(row_count(dir.path()), before, "空串 / 空白不落行");

    // create 分支：带键 → 门面归一落库
    let (s, v) = post_upsert(
        &app,
        r#""body":"upsert 首版正文","occurred_at":"2024-03-12T09:00:00+08:00""#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], true, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(
        row.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "create 分支设值"
    );

    // update 分支：不传保旧
    let (s, v) = post_upsert(&app, r#""body":"upsert 第二版正文不带发生时间键""#).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], false, "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.body, "upsert 第二版正文不带发生时间键");
    assert_eq!(
        row.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "update 分支不传保旧"
    );

    // 批 J 评审小项钉住：update 分支（body 变更）的显式空串走归一 → 400
    // 而非视同缺席（空串是坏输入，fail-closed；no-op 路径不触发归一见下）
    // 尾引号值经 format 拼接（raw string 的收尾引号歧义绕开）
    let empty_occ = "\"body\":\"upsert 第二版正文空串发生时间\",\"occurred_at\":\"\"";
    let (s, v) = post_upsert(&app, empty_occ).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"]
            .as_str()
            .unwrap_or_default()
            .contains("occurred_at"),
        "{v}"
    );
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(
        row.body, "upsert 第二版正文不带发生时间键",
        "坏串整体不落库"
    );

    // no-op 早退在归一之前：同 body + 非法值 → 200、行不动（键被忽略）
    let (s, v) = post_upsert(
        &app,
        r##""body":"upsert 第二版正文不带发生时间键","occurred_at":"""##,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], false, "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.body, "upsert 第二版正文不带发生时间键");
    assert_eq!(
        row.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "no-op 不动行"
    );

    // update 分支：显式 null 等于不传（保留）
    let (s, v) = post_upsert(
        &app,
        r#""body":"upsert 第二版半正文显式 null 发生时间","occurred_at":null"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], false, "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.body, "upsert 第二版半正文显式 null 发生时间");
    assert_eq!(
        row.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "null = 保留"
    );

    // update 分支：传键设值
    let (s, v) = post_upsert(
        &app,
        r#""body":"upsert 第三版正文改发生时间","occurred_at":"2025-05-06T07:08:09Z""#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(
        row.occurred_at, "2025-05-06T07:08:09.000000000Z",
        "update 分支设值"
    );

    // update 分支非法 → 400，行不动（归一在 handler）
    let (s, v) = post_upsert(
        &app,
        r#""body":"不应落库的 upsert 正文内容","occurred_at":"bad""#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("occurred_at"), "{v}");
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(row.body, "upsert 第三版正文改发生时间", "非法更新不落库");

    // create 分支：显式 null 等于缺省（创建时刻）
    let (s, v) = post_upsert_src(
        &app,
        "lt:file:occurred/null.md",
        r#""body":"upsert create 分支显式 null 发生时间","occurred_at":null"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], true, "{v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        row.occurred_at, row.created_at,
        "create 分支 null = 创建时刻"
    );
}

/// 响应里的命中 id 序（列表端点是裸数组，检索端点是带 `hits` 键的对象）。
fn ids_of(v: &serde_json::Value) -> Vec<String> {
    let rows = v["hits"].as_array().or_else(|| v.as_array()).unwrap();
    rows.iter()
        .map(|h| h["id"].as_str().unwrap().to_string())
        .collect()
}

/// `since` / `until` 按发生时间过滤（列表与检索两面）：创建在今日、发生在
/// 2024-03 的行被 2024-03 窗命中、被今日窗剔除；库内缺值行按 created_at
/// 命中；检索命中 DTO 带 `occurred_at` 读键。
#[tokio::test]
async fn rest_since_until_filter_on_occurred_at_list_and_search() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    let early = seed(
        &lt,
        "时间轴早发生：去年三月上线了网关限流",
        Some("2024-03-01T00:00:00Z"),
    )
    .await;
    let fresh = seed(&lt, "时间轴今日发生：刚确认的网关限流结论", None).await;
    let legacy = seed(&lt, "时间轴缺值行：没有发生时间的网关限流旧条目", None).await;
    {
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        conn.execute(
            "UPDATE memories SET occurred_at = NULL, \
             created_at = '2025-06-15T00:00:00.000000000Z' WHERE id = ?1",
            rusqlite::params![legacy.id],
        )
        .unwrap();
    }
    let now = chrono::Utc::now();
    let (today_since, today_until) = (
        (now - chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        (now + chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
    );

    let (_, v) = req(
        &app,
        "GET",
        "/api/memories?since=2024-03-01T00:00:00Z&until=2024-03-01T23:59:59Z",
        None,
    )
    .await;
    assert_eq!(
        ids_of(&v),
        vec![early.id.clone()],
        "列表：发生时间在 2024-03 的行被该窗命中（创建在今日）"
    );
    let (_, v) = req(
        &app,
        "GET",
        "/api/memories?since=2025-06-15T00:00:00Z&until=2025-06-15T23:59:59Z",
        None,
    )
    .await;
    assert_eq!(
        ids_of(&v),
        vec![legacy.id.clone()],
        "列表：缺值行按 created_at 命中"
    );
    let (_, v) = req(
        &app,
        "GET",
        &format!("/api/memories?since={today_since}&until={today_until}"),
        None,
    )
    .await;
    assert_eq!(
        ids_of(&v),
        vec![fresh.id.clone()],
        "列表：今日窗剔除创建在今日但发生在 2024-03 的行"
    );

    let (s, v) = req(
        &app,
        "GET",
        "/api/search?q=网关限流&since=2024-03-01T00:00:00Z&until=2024-03-01T23:59:59Z",
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids_of(&v), vec![early.id.clone()], "检索：按发生时间过滤");
    assert_eq!(
        v["hits"][0]["occurred_at"],
        "2024-03-01T00:00:00.000000000Z"
    );
    let (s, v) = req(
        &app,
        "GET",
        &format!("/api/search?q=网关限流&since={today_since}&until={today_until}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids_of(&v), vec![fresh.id.clone()], "检索：今日窗只剩缺省行");
}
