//! M85（A1 记忆级 TTL，R-M85-2/3）REST 面端到端：save 可选 `expires_at`
//! （合法归一 201 带键 / 非法 400）；列表与检索面缺省滤过期行、
//! `include_expired=true` 显式含过期；永续行全程零漂移；get 单条带字段
//! 直取（TTL = 检索不可见而非不存在）。终审清偿两 Important 补测：
//! UI 编辑面 TTL 保旧（I-1）与 /api/index 索引面滤过期行（I-2）。

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use tower::ServiceExt;

fn state_with(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    // 对齐 run() 无鉴权装配（R-B15-2：save 即 active 可检索——TTL
    // 隐身断言与 status 可见性正交，语义保持）
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        lingtai_server::governance::effective_auto_review_policy(
            &lingtai_server::governance::GovernanceCfg::default(),
            false,
        ),
    ));
    AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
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
    }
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

#[tokio::test]
async fn memory_ttl_rest_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let st = state_with(dir.path());
    let app = build_router(st.clone());

    // 1) save 带 TTL（过去时刻）→ 201 + 响应带归一 expires_at 键
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"semantic","body":"临时使用旧版构建链偏好","expires_at":"2020-01-01T00:00:00Z"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(
        v["expires_at"].as_str().unwrap(),
        "2020-01-01T00:00:00.000000000Z",
        "响应带归一 expires_at：{v}"
    );
    let expired_id = v["id"].as_str().unwrap().to_string();

    // 2) save 永续（不传键）→ 201 + 不带 expires_at 键（wire 零漂移）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"semantic","body":"长期偏好用新版构建链"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(
        v.get("expires_at").is_none(),
        "永续行不带 expires_at 键（skip None）：{v}"
    );
    let forever_id = v["id"].as_str().unwrap().to_string();

    // 3) save 非法形态 → 400
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"semantic","body":"temporary","expires_at":"not-a-time"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "非法形态 400：{v}");

    // 4) 列表缺省 → 过期行隐身、永续行在
    let (s, v) = req(&app, "GET", "/api/memories?limit=100", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(
        !ids.contains(&expired_id.as_str()),
        "过期行列表缺省隐身：{v}"
    );
    assert!(ids.contains(&forever_id.as_str()));

    // 5) 列表 include_expired=true → 过期行可见
    let (s, v) = req(
        &app,
        "GET",
        "/api/memories?limit=100&include_expired=true",
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(ids.contains(&expired_id.as_str()), "include 面可见：{v}");
    assert!(ids.contains(&forever_id.as_str()));

    // 6) 检索面缺省 → 过期行不进 hits；include_expired=true 可进
    //    （响应为 `{"hits": [...]}` 对象包络——rewritten/graph_hits 键
    //    按条件缺席）
    let (s, v) = req(&app, "GET", "/api/search?q=构建链", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let hit_ids: Vec<&str> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["id"].as_str())
        .collect();
    assert!(
        !hit_ids.contains(&expired_id.as_str()),
        "过期行检索缺省隐身：{v}"
    );
    let (s, v) = req(
        &app,
        "GET",
        "/api/search?q=构建链&include_expired=true",
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let hit_ids: Vec<&str> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["id"].as_str())
        .collect();
    assert!(
        hit_ids.contains(&expired_id.as_str()),
        "检索 include 面可见：{v}"
    );

    // 7) get 单条 → 过期行 200 带字段直取（不滤——TTL = 检索不可见而非不存在）
    let (s, v) = req(&app, "GET", &format!("/api/memories/{expired_id}"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["expires_at"].as_str().unwrap(),
        "2020-01-01T00:00:00.000000000Z"
    );

    // 8) PATCH 修 TTL（快审 F1 出口）：typo 过期行续期到远未来 → 列表
    //    复见（写后可改——不传键 = 保留、传合法 = 设值）
    let (s, v) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{expired_id}"),
        Some(r#"{"expires_at":"2099-06-01T00:00:00Z"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "PATCH 续期 200：{v}");
    assert_eq!(
        v["expires_at"].as_str().unwrap(),
        "2099-06-01T00:00:00.000000000Z",
        "PATCH 后 TTL 已更新：{v}"
    );
    let (s, v) = req(&app, "GET", "/api/memories?limit=100", None).await;
    assert_eq!(s, StatusCode::OK);
    let ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(ids.contains(&expired_id.as_str()), "续期后列表复见：{v}");

    // 9) PATCH 不传键 = 保留 TTL（远未来仍在）；非法形态 400
    let (s, v) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{expired_id}"),
        Some(r#"{"title":"续期后的临时偏好"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["expires_at"].as_str().unwrap(),
        "2099-06-01T00:00:00.000000000Z",
        "PATCH 不传 expires_at 保旧值：{v}"
    );
    let (s, v) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{expired_id}"),
        Some(r#"{"expires_at":"bad"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "PATCH 非法 TTL 400：{v}");
}

/// 终审 I-1：Web UI 编辑面无 TTL 字段——REST 设 expires_at 后经 UI edit
/// 改错别字，TTL 必须保旧（不清空变永续；与 PATCH/upsert 的「不传=保旧」
/// 语义对齐）。
#[tokio::test]
async fn ui_edit_preserves_ttl_set_via_rest() {
    let dir = tempfile::tempdir().unwrap();
    let st = state_with(dir.path());
    let app = build_router(st.clone());

    // 1) REST 设 TTL（远未来——仍在有效期内的临时记忆）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"semantic","body":"带 TTL 的临时偏好正文","expires_at":"2099-06-01T00:00:00Z"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let id = v["id"].as_str().unwrap().to_string();

    // 2) 编辑提交（REST PATCH 改 body——不带 expires_at 键；旧 UI 表单
    //    同语义已随 Rust 版页面退役）
    let (s2, v2) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        Some(r#"{"title":"改后标题","body":"带 TTL 的临时偏好正文（改错别字后）"}"#.into()),
    )
    .await;
    assert_eq!(s2, StatusCode::OK, "{v2}");

    // 3) TTL 保留：编辑改的是正文，expires_at 不被静默清空
    let (s, v) = req(&app, "GET", &format!("/api/memories/{id}"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["expires_at"].as_str().unwrap(),
        "2099-06-01T00:00:00.000000000Z",
        "UI 编辑面无 TTL 字段：expires_at 保旧不清空：{v}"
    );
    assert!(
        v["body"].as_str().unwrap().contains("改错别字后"),
        "正文确已改写：{v}"
    );
}

/// 终审 I-2：/api/index 索引面（≤max_lines 行的 Memory.md 视图）滤 TTL
/// 过期行——与 REST 列表/检索缺省同口径。
#[tokio::test]
async fn index_view_hides_expired_rows() {
    let dir = tempfile::tempdir().unwrap();
    let st = state_with(dir.path());
    let app = build_router(st.clone());

    // 1) 过期行 + 永续行（同 scope 落库）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"semantic","body":"早已过期的临时条目正文","expires_at":"2020-01-01T00:00:00Z"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let expired_id = v["id"].as_str().unwrap().to_string();
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"semantic","body":"长期永续的稳定条目正文"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let forever_id = v["id"].as_str().unwrap().to_string();

    // 2) /api/index 索引面：过期行不出、永续行在
    let (s, md) = req(&app, "GET", "/api/index?scope=personal:hjx", None).await;
    assert_eq!(s, StatusCode::OK, "{md}");
    let md = md.as_str().unwrap();
    assert!(!md.contains(&expired_id), "过期行不出索引面：{md}");
    assert!(md.contains(&forever_id), "永续行在索引面：{md}");
}

/// M93 T4（M85-b 跟进）：Web UI 三面 TTL 指示——pending 期 `/review`
/// 队列 meta 行与首页检索 meta 行均追加「 · 到期 <RFC3339>」（仅有值时）；
/// 详情 fields 表恒有 expires_at 行（NULL = 永续 → `—`，沿令牌页先例）；
/// 永续行 meta 不追加（零漂移铁则）。
#[tokio::test]
async fn expires_at_visible_in_list_search_and_detail() {
    let dir = tempfile::tempdir().unwrap();
    let st = state_with(dir.path());
    let app = build_router(st.clone());

    // 1) REST 落一条带 TTL 的记忆（DirectBackend 恒落 pending——M1 语义）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"semantic","body":"带 TTL 展示的临时偏好正文","expires_at":"2030-01-01T00:00:00Z"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let ttl_id = v["id"].as_str().unwrap().to_string();

    // 2) pending 期：REST 单读带 expires_at 原值（旧 /review 队列页 meta
    //    行展示已随 Rust 版页面退役）
    let (s, v0) = req(&app, "GET", &format!("/api/memories/{ttl_id}"), None).await;
    assert_eq!(s, StatusCode::OK, "{v0}");
    // R-B15-2：无鉴权装配缺省自动批 → active（恒落待审旧义属有鉴权形态）
    assert_eq!(
        v0["status"].as_str().unwrap(),
        "active",
        "无鉴权新写自动批：{v0}"
    );

    // 3) 批准转 active（REST PATCH）
    let (s3, v3) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{ttl_id}"),
        Some(r#"{"status":"active"}"#.into()),
    )
    .await;
    assert_eq!(s3, StatusCode::OK, "{v3}");

    // 4) 检索（列表面，静态前端 /app/search 同门面）：命中 hit 带 TTL
    let (s, v) = req(
        &app,
        "GET",
        "/api/search?q=%E4%B8%B4%E6%97%B6%E5%81%8F%E5%A5%BD",
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    let hit = hits
        .iter()
        .find(|h| h["id"].as_str() == Some(ttl_id.as_str()))
        .unwrap_or_else(|| panic!("检索命中该条：{v}"));
    assert!(
        hit["expires_at"]
            .as_str()
            .unwrap_or("")
            .starts_with("2030-01-01"),
        "hit 带 TTL（expires_at）：{v}"
    );

    // 5) 详情（REST 单读——旧 /memories/{id} 详情页已退役）：expires_at
    //    原值在场
    let (s, v5) = req(&app, "GET", &format!("/api/memories/{ttl_id}"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        v5["expires_at"]
            .as_str()
            .unwrap_or("")
            .starts_with("2030-01-01"),
        "详情 expires_at 带值：{v5}"
    );

    // 6) 无 TTL 记忆：详情表恒有 expires_at 行、值 `—`（em dash）；
    //    检索 meta 零漂移——不追加「到期」
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"semantic","body":"长期永续的稳定偏好正文"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let forever_id = v["id"].as_str().unwrap().to_string();
    let (s, v6) = req(&app, "GET", &format!("/api/memories/{forever_id}"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        v6["expires_at"].is_null(),
        "永续行 expires_at 恒 null：{v6}"
    );
    // 永续零漂移改 REST hit 面断言
    let (s, v) = req(&app, "GET", "/api/search?q=%E6%B0%B8%E7%BB%AD", None).await;
    assert_eq!(s, StatusCode::OK);
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    let hit = hits
        .iter()
        .find(|h| h["id"].as_str() == Some(forever_id.as_str()))
        .unwrap_or_else(|| panic!("检索命中永续条：{v}"));
    assert!(
        hit["expires_at"].is_null(),
        "永续行 hit 不带 expires_at（零漂移不追加）：{v}"
    );
}
