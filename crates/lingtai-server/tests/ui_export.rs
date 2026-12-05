//! UI 导出集成测试（`/ui/export` 页 + `/ui/export/download` 流式下载）：
//! admin 门（超管 cookie 通、无认证拒、普通账号 403——users 页同款门）、
//! 缺省记忆层单文件 Markdown、`with_transcripts` 追加 T0 节（截断标注
//! 不静默）、`scope` 前缀过滤。响应为 attachment（Content-Disposition），
//! 逐条内容与 CLI 导出同款 frontmatter 口径（core `memory_md` /
//! `transcript_md` 复用）。

mod common;

use common::{DataDir, authed_test_app};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-uiexport-bootstrap";

/// 任意 method + 头 + body 的请求（tests/users.rs 同款）。
async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &str,
) -> axum::response::Response {
    let b = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::from(body.to_string()))
        .unwrap();
    let (mut parts, _) = b.into_parts();
    for (k, v) in headers {
        parts.headers.insert(
            axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            axum::http::HeaderValue::from_str(v).unwrap(),
        );
    }
    app.clone()
        .oneshot(Request::from_parts(parts, Body::from(body.to_string())))
        .await
        .unwrap()
}

async fn body_string(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// UI cookie 通道头（bootstrap 超管）。
fn ui_root() -> Vec<(String, String)> {
    vec![("cookie".to_string(), format!("lingtai_auth={BOOTSTRAP}"))]
}

fn nm(body: &str, scope: &str) -> lingtai_types::model::NewMemory {
    lingtai_types::model::NewMemory {
        type_: lingtai_types::model::MemoryType::Semantic,
        scope: scope.into(),
        title: Some("UI 导出验证条".into()),
        body: body.into(),
        confidence: 0.9,
        status: lingtai_types::model::MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
    }
}

async fn seed_memories(lt: &lingtai_memory::Lingtai) {
    lt.add(nm("alice 的导出内容样例足够长", "personal:alice"))
        .await
        .unwrap();
    lt.add(nm("eng 团队的导出内容样例足够长", "team:eng"))
        .await
        .unwrap();
}

async fn seed_transcript(lt: &lingtai_memory::Lingtai) {
    use lingtai_store::backend::StoreBackend;
    StoreBackend::upsert_transcript_tristate_timed(
        lt.store.as_ref(),
        &lingtai_types::model::NewTranscript {
            owner: "alice".into(),
            machine: "m1".into(),
            project: "demo".into(),
            session_id: "s1".into(),
            agent: "claude".into(),
            content: "字".repeat(120),
            untrusted: false,
        },
        None,
    )
    .await
    .unwrap();
}

/// 页面门：无认证拒之门外；超管可见表单。
#[tokio::test]
async fn ui_export_page_admin_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;

    let resp = req(&app, "GET", "/ui/export", &[], "").await;
    assert_ne!(resp.status(), StatusCode::OK, "无认证不得进导出页");

    let resp = req(&app, "GET", "/ui/export", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(
        html.contains("action=\"/ui/export/download\""),
        "表单指向下载端点：{html:.200}"
    );
    assert!(html.contains("name=\"with_transcripts\""), "T0 开关在表单");
}

/// M97 终审 F-1：导出页壳语言随请求（原 page() 硬编码 zh 壳嵌英文正文；
/// 现 page_named 直传 lang）——en cookie 下壳/表单全 en；zh 缺省零漂移。
#[tokio::test]
async fn ui_export_page_en_shell() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;

    // 超管 cookie + lt-lang=en（双 cookie 单头——分号分隔）
    let headers = vec![(
        "cookie".to_string(),
        format!("lingtai_auth={BOOTSTRAP}; lt-lang=en"),
    )];
    let resp = req(&app, "GET", "/ui/export", &headers, "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(
        html.contains("<html lang=\"en\">"),
        "壳 lang en：{html:.300}"
    );
    assert!(
        html.contains("Data export · LingTai"),
        "页题 en：{html:.300}"
    );
    assert!(html.contains(">Memories</a>"), "导航 en：{html:.300}");
    assert!(
        html.contains("Download export"),
        "表单提交按钮 en：{html:.300}"
    );
    // zh 壳不残留（导航组与页题）
    for zh in ["<html lang=\"zh\"", ">记忆</a>", "数据导出 · 灵台"] {
        assert!(!html.contains(zh), "zh 壳 {zh:?} 不应残留：{html:.300}");
    }

    // zh 缺省零漂移：同一超管不带 lt-lang → zh 壳
    let resp = req(&app, "GET", "/ui/export", &ui_root(), "").await;
    let html = body_string(resp).await;
    assert!(
        html.contains("<html lang=\"zh\""),
        "缺省应保持 zh：{html:.300}"
    );
    assert!(html.contains("数据导出 · 灵台"), "缺省页题 zh：{html:.300}");
}

/// 下载门：无认证拒、普通账号 403。
#[tokio::test]
async fn ui_export_download_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;

    let resp = req(&app, "GET", "/ui/export/download", &[], "").await;
    assert_ne!(resp.status(), StatusCode::OK, "无认证不得下载");

    // 建普通账号（REST——/ui/users/create 已随 Rust 版 UI 退役）→
    // 响应 JSON 直取 token → cookie → 403
    let resp = req(
        &app,
        "POST",
        "/api/users",
        &[
            ("authorization".to_string(), format!("Bearer {BOOTSTRAP}")),
            ("content-type".to_string(), "application/json".into()),
        ],
        r#"{"username":"bob","is_admin":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let tok = body_string(resp).await;
    let tok = serde_json::from_str::<serde_json::Value>(&tok).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(tok.len(), 64, "REST 建号应回 64 位 hex token：{tok}");
    let resp = req(
        &app,
        "GET",
        "/ui/export/download",
        &[("cookie".to_string(), format!("lingtai_auth={tok}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "普通账号 403");
}

/// 缺省下载：记忆层单文件 markdown 附件、无 transcripts 节、scope 过滤生效。
#[tokio::test]
async fn ui_export_download_defaults_and_scope_filter() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;
    seed_transcript(&lt).await;

    let resp = req(&app, "GET", "/ui/export/download", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/markdown; charset=utf-8"
    );
    let cd = resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        cd.starts_with("attachment; filename=\"lingtai-export-"),
        "附件名：{cd}"
    );
    let md = body_string(resp).await;
    assert!(md.contains("# lingtai memory export"), "文档头");
    assert!(md.contains("## memories"), "记忆节");
    assert!(md.contains("alice 的导出内容样例足够长"));
    assert!(md.contains("eng 团队的导出内容样例足够长"));
    assert!(!md.contains("## transcripts"), "缺省无 T0 节");
    assert!(md.contains("type: semantic"), "frontmatter 口径与 CLI 同款");

    // scope 前缀过滤：只 alice
    let resp = req(
        &app,
        "GET",
        "/ui/export/download?scope=personal%3Aalice",
        &ui_root(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let md = body_string(resp).await;
    assert!(md.contains("alice 的导出内容样例足够长"));
    assert!(
        !md.contains("eng 团队的导出内容样例足够长"),
        "scope 过滤生效"
    );
}

/// with_transcripts：T0 节在场 + max_chars 截断标注不静默。
#[tokio::test]
async fn ui_export_download_with_transcripts_truncation() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;
    seed_transcript(&lt).await;

    let resp = req(
        &app,
        "GET",
        "/ui/export/download?with_transcripts=1&max_chars=50",
        &ui_root(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let md = body_string(resp).await;
    assert!(md.contains("## transcripts"), "T0 节在场");
    assert!(md.contains("owner: alice"));
    assert!(md.contains("session_id: s1"));
    assert!(md.contains("truncated: true"), "截断如实标注");
    assert!(md.contains("chars_total: 120"), "原始长度标注");
}
