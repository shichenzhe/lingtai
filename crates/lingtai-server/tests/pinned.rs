//! REST 面置顶位端到端：列表 `pinned=` 过滤（与 status 叠加、非布尔值 400、与
//! `source` 不同现）、DTO 恒带 `pinned` 键。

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

/// 无鉴权态 AppState（occurred_at.rs 同款）。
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

/// 直落一条 active 行（REST save 落 pending，不进缺省列表的 active 过滤）。
/// episodic 不受 semantic/procedural 的正文 ≥ 10 字符约束（种子短正文）。
async fn seed(lt: &Lingtai, body: &str, pinned: bool) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: None,
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: Some(pinned),
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn list_filters_by_pinned() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    seed(&lt, "置顶甲", true).await;
    seed(&lt, "置顶乙", true).await;
    seed(&lt, "未置顶", false).await;

    let (status, v) = req(
        &app,
        "GET",
        "/api/memories?pinned=true&status=active&order=created_at_asc",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let mut bodies: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["body"].as_str().unwrap())
        .collect();
    bodies.sort_unstable();
    assert_eq!(bodies, ["置顶乙", "置顶甲"], "只回置顶且 active 的两条");

    let (status, v) = req(&app, "GET", "/api/memories?pinned=false", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 1, "pinned=false 取另一边：{v}");

    let (status, v) = req(&app, "GET", "/api/memories", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 3, "缺省不过滤");
    let mut flags: Vec<bool> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["pinned"].as_bool().expect("DTO 恒带布尔 pinned 键"))
        .collect();
    flags.sort_unstable();
    assert_eq!(flags, [false, true, true], "DTO 恒带 pinned 键：{v}");

    let (status, _) = req(&app, "GET", "/api/memories?pinned=maybe", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "非布尔值 400");

    let (status, _) = req(&app, "GET", "/api/memories?source=lt:t:x&pinned=true", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "与 source 不同现");
}

#[tokio::test]
async fn patch_sets_and_clears_pinned() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    let m = seed(&lt, "可置顶的行", false).await;
    let uri = format!("/api/memories/{}", m.id);

    let (status, v) = req(&app, "PATCH", &uri, Some(r#"{"pinned":true}"#.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], true, "响应带置顶后的 DTO");
    let got = lt.get(&m.id).await.unwrap().unwrap();
    assert!(got.pinned, "库里已置顶");

    let (status, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"body":"改过的正文"}"#.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        (v["pinned"].as_bool(), v["body"].as_str()),
        (Some(true), Some("改过的正文")),
        "不传 pinned 的 PATCH 不动置顶位"
    );

    let (status, v) = req(&app, "PATCH", &uri, Some(r#"{"pinned":false}"#.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], false, "取消置顶");

    let (status, _) = req(
        &app,
        "PATCH",
        "/api/memories/01JUNKNOWN0000000000000000",
        Some(r#"{"pinned":true}"#.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "未知 id 404");
}

#[tokio::test]
async fn upsert_by_source_carries_pinned() {
    let dir = DataDir::new();
    let (_lt, app) = state_with(dir.path());
    // mtime 取远未来（2101 年起）：仲裁拿条目的 modified_at 比请求 mtime，
    // 取 1970 年的值会被判成旧内容拒更新（skipped_stale），走不到 update 分支。
    // (请求体, 这次是否新建, 这次之后库里置顶行应有几条)
    let calls = [
        (
            r#"{"source":"lt:import:a","body":"第一版","scope":"personal:hjx","mtime":4102444801,"pinned":true}"#,
            true,
            1usize,
        ),
        (
            r#"{"source":"lt:import:a","body":"第二版","scope":"personal:hjx","mtime":4102444802,"pinned":true}"#,
            false,
            1,
        ),
        (
            r#"{"source":"lt:import:a","body":"第三版","scope":"personal:hjx","mtime":4102444803}"#,
            false,
            1,
        ),
        (
            r#"{"source":"lt:import:a","body":"第四版","scope":"personal:hjx","mtime":4102444804,"pinned":false}"#,
            false,
            0,
        ),
    ];
    for (body, created, want) in calls {
        let (status, v) = req(
            &app,
            "POST",
            "/api/memories/upsert-by-source",
            Some(body.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["created"], created, "{v}");
        assert_eq!(v["skipped_stale"], false, "必须真走到写入分支：{v}");
        let (status, v) = req(&app, "GET", "/api/memories?pinned=true", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v.as_array().unwrap().len(), want, "置顶行数：{v}");
    }
}
