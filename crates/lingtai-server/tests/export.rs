//! 导出集成测试（`GET /api/export` Markdown 附件下载——`/app/export` 静态
//! 页的数据面）：超管门（无认证 401、普通账号 403——users 面同款门）、
//! 缺省记忆层单文件 Markdown、`with_transcripts` 追加 T0 节（截断标注
//! 不静默）、`scope` 前缀过滤、`archive=zip` OKF 树形打包（scope/底账/
//! 截断照常生效，非法值 400）。响应为 attachment（Content-Disposition），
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

/// 浏览器 cookie 通道头（bootstrap 超管）。
fn ui_root() -> Vec<(String, String)> {
    vec![("cookie".to_string(), format!("lingtai_auth={BOOTSTRAP}"))]
}

fn nm(body: &str, scope: &str) -> lingtai_types::model::NewMemory {
    lingtai_types::model::NewMemory {
        type_: lingtai_types::model::MemoryType::Semantic,
        scope: scope.into(),
        title: Some("导出验证条".into()),
        body: body.into(),
        confidence: 0.9,
        status: lingtai_types::model::MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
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

/// 下载门：无认证 401；普通账号 403（403 体的面名指认 export）。
#[tokio::test]
async fn export_download_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;

    let resp = req(&app, "GET", "/api/export", &[], "").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "无认证不得下载");

    // 建普通账号（REST）→ 响应 JSON 直取 token → cookie → 403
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
        "/api/export",
        &[("cookie".to_string(), format!("lingtai_auth={tok}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "普通账号 403");
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        v["error"], "forbidden for scope export as admin",
        "403 体面名 export"
    );
}

/// 缺省下载：记忆层单文件 markdown 附件、无 transcripts 节（文件头标
/// 「未含」）、scope 过滤生效；
/// 端点在 `/api` 树内（响应带 `x-lingtai-storage` 只读头）。
#[tokio::test]
async fn export_defaults_and_scope_filter() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;
    seed_transcript(&lt).await;

    let resp = req(&app, "GET", "/api/export", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/markdown; charset=utf-8"
    );
    assert!(
        resp.headers().get("x-lingtai-storage").is_some(),
        "导出端点应在 /api 树内（带 x-lingtai-storage 头）"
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
    assert!(
        md.contains("- transcripts: 0 rows（未含）"),
        "缺省不带底账——文件头如实标注「未含」：{md}"
    );
    assert!(md.contains("type: semantic"), "frontmatter 口径与 CLI 同款");

    // scope 前缀过滤：只 alice
    let resp = req(
        &app,
        "GET",
        "/api/export?scope=personal%3Aalice",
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

/// 多范围导出：`scope` 逗号多值（split_multi_param 铁则——逐段 trim、
/// 空段 400、超 64 段 400）；命中多个范围的记忆，文档头列出全部范围。
/// 单值与缺参行为零漂移。
#[tokio::test]
async fn export_scope_accepts_multiple_values() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for (body, scope) in [
        ("alice 的导出内容样例足够长", "personal:alice"),
        ("eng 团队的导出内容样例足够长", "team:eng"),
        ("demo 项目的导出内容样例足够长", "project:demo"),
    ] {
        lt.add(nm(body, scope)).await.unwrap();
    }

    // 勾选两个范围（含首尾空白段）：并集命中
    let resp = req(
        &app,
        "GET",
        "/api/export?scope=personal%3Aalice%2C%20project%3Ademo",
        &ui_root(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let md = body_string(resp).await;
    assert!(md.contains("alice 的导出内容样例足够长"));
    assert!(md.contains("demo 项目的导出内容样例足够长"));
    assert!(
        !md.contains("eng 团队的导出内容样例足够长"),
        "未勾选的范围不入导出"
    );
    assert!(
        md.contains("scope filter: personal:alice, project:demo"),
        "文档头列出全部勾选范围：{md}"
    );

    // 空段 400（拼错立即暴露）
    let resp = req(
        &app,
        "GET",
        "/api/export?scope=personal%3Aalice%2C",
        &ui_root(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "空段 → 400");

    // 超 64 段 400
    let many = vec!["personal:alice"; 65].join(",");
    let resp = req(
        &app,
        "GET",
        &format!("/api/export?scope={many}"),
        &ui_root(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "超 64 段 → 400");
}

/// with_transcripts：T0 节在场 + max_chars 截断标注不静默。
#[tokio::test]
async fn export_with_transcripts_truncation() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    seed_memories(&lt).await;
    seed_transcript(&lt).await;

    let resp = req(
        &app,
        "GET",
        "/api/export?with_transcripts=1&max_chars=50",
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

    // 带范围过滤 + 附带底账：文件头明示底账跨全部 owner、不受范围过滤
    let resp = req(
        &app,
        "GET",
        "/api/export?scope=personal%3Aalice&with_transcripts=1",
        &ui_root(),
        "",
    )
    .await;
    let md = body_string(resp).await;
    assert!(
        md.contains("scope filter: personal:alice"),
        "文档头列出范围：{md}"
    );
    assert!(
        md.contains("transcripts: 1 rows（全部所有者，不受 scope 过滤）"),
        "附带底账时文档头明示跨 owner：{md}"
    );
}

/// zip 响应反解顶层目录名：Content-Disposition 的
/// `attachment; filename="lingtai-export-<ts>.zip"` 去包裹得
/// `lingtai-export-<ts>`（zip 内全部条目共享此前缀）。
fn zip_root(resp: &axum::response::Response) -> String {
    let cd = resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap();
    cd.strip_prefix("attachment; filename=\"")
        .and_then(|f| f.strip_suffix(".zip\""))
        .unwrap_or_else(|| panic!("非 zip 附件名形态：{cd}"))
        .to_string()
}

/// `archive=zip`：OKF 树形打包——`application/zip` 附件，zip 内顶层
/// 目录 `lingtai-export-<ts>/`（root 从附件名反解）；记忆树与 INDEX.md
/// 与 CLI 磁盘面同一渲染单点（文件全文 = `memory_md` 逐字节）。
#[tokio::test]
async fn export_archive_zip_okf_tree() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let m_alice = lt
        .add(nm("alice 的导出内容样例足够长", "personal:alice"))
        .await
        .unwrap();
    let m_eng = lt
        .add(nm("eng 团队的导出内容样例足够长", "team:eng"))
        .await
        .unwrap();

    let resp = req(&app, "GET", "/api/export?archive=zip", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/zip"
    );
    let cd = resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        cd.starts_with("attachment; filename=\"lingtai-export-"),
        "附件名：{cd}"
    );
    assert!(cd.ends_with(".zip\""), "附件名 .zip 结尾：{cd}");
    let root = zip_root(&resp);

    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
        .await
        .unwrap();
    let bytes = bytes.to_vec();
    assert_eq!(&bytes[..4], b"PK\x03\x04", "zip 魔数");

    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let names: Vec<String> = (0..z.len())
        .map(|i| z.by_index_raw(i).unwrap().name().to_string())
        .collect();
    assert!(
        names.contains(&format!("{root}/INDEX.md")),
        "INDEX：{names:?}"
    );
    let p_alice = format!("{root}/personal/alice/memories/{}.md", m_alice.id);
    assert!(names.contains(&p_alice), "personal 记忆文件：{names:?}");
    assert!(
        names.contains(&format!("{root}/team/eng/memories/{}.md", m_eng.id)),
        "team 记忆文件：{names:?}"
    );
    let mut s = String::new();
    std::io::Read::read_to_string(&mut z.by_name(&p_alice).unwrap(), &mut s).unwrap();
    assert!(
        s == lingtai_store::export::memory_md(&m_alice),
        "文件全文 = memory_md 逐字节（frontmatter 口径与磁盘面同款）：{s}"
    );
}

/// `archive=zip` + scope 过滤 + `with_transcripts`：树条目只含被选
/// scope 的记忆文件（过滤与平铺面同源——SQL 层过滤）；transcripts 追加
/// `transcripts/<owner>/<id>.md`（底账跨 owner 不受 scope 过滤）。
#[tokio::test]
async fn export_archive_zip_scope_filter_and_transcripts() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let m_alice = lt
        .add(nm("alice 的导出内容样例足够长", "personal:alice"))
        .await
        .unwrap();
    let m_eng = lt
        .add(nm("eng 团队的导出内容样例足够长", "team:eng"))
        .await
        .unwrap();
    use lingtai_store::backend::StoreBackend;
    let t_up = StoreBackend::upsert_transcript_tristate_timed(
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

    let resp = req(
        &app,
        "GET",
        "/api/export?archive=zip&scope=personal%3Aalice&with_transcripts=1",
        &ui_root(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let root = zip_root(&resp);

    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
        .await
        .unwrap();
    let bytes = bytes.to_vec();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let names: Vec<String> = (0..z.len())
        .map(|i| z.by_index_raw(i).unwrap().name().to_string())
        .collect();
    assert!(
        names.contains(&format!("{root}/personal/alice/memories/{}.md", m_alice.id)),
        "被选 scope 的记忆文件在场：{names:?}"
    );
    assert!(
        names.contains(&format!("{root}/transcripts/alice/{}.md", t_up.record.id)),
        "transcripts 追加条目在场：{names:?}"
    );
    assert!(
        !names.contains(&format!("{root}/team/eng/memories/{}.md", m_eng.id)),
        "scope 过滤生效——未选范围不入 zip：{names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with(&format!("{root}/team/"))),
        "team 前缀零残留：{names:?}"
    );
}

/// 非法 `archive` 值 400（拼错立即可见，不静默折回缺省——users 面
/// `export_format` 同款惯例）；显式空串同归 400。
#[tokio::test]
async fn export_archive_bad_value_400() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let resp = req(&app, "GET", "/api/export?archive=exe", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = body_string(resp).await;
    let err = serde_json::from_str::<serde_json::Value>(&body).unwrap()["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(err.contains("accepts `zip`"), "指路文案：{err}");
    assert!(err.contains("exe"), "原值指认：{err}");

    // 键在场即须合法——显式空串同归 400（缺席才是平铺缺省）
    let resp = req(&app, "GET", "/api/export?archive=", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "空串 → 400");
}
