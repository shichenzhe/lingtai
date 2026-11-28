//! M85（A1 记忆级 TTL，R-M85-2/3）REST 面端到端：save 可选 `expires_at`
//! （合法归一 201 带键 / 非法 400）；列表与检索面缺省滤过期行、
//! `include_expired=true` 显式含过期；永续行全程零漂移；get 单条带字段
//! 直取（TTL = 检索不可见而非不存在）。

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::Lingtai;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::{AppState, build_router};
use tower::ServiceExt;

fn state_with(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(lt.clone(), "personal:hjx", "default"));
    AppState {
        lt,
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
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
