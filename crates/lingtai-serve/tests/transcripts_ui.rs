//! /transcripts 下钻页 + 会话底账列表页集成测试（2026-11-30/12-01，
//! oneshot 驱动真实 router；tempdir data_dir；身份源 = bootstrap 超管 +
//! users 表）。
//!
//! 覆盖面：详情页 sources 的 `lt:t:` 指针链接化；查看页双语义（指针
//! 解析哈希门控 / 行 id 直读）；owner 恒请求者（UI 不收 owner 参数——
//! 租户收口）；missing 200 占位（R-M31-3）；他人行 404 防探测同形；
//! 列表页（12-01）：行渲染与下钻链接 / owner 硬门（普通用户仅本人）/
//! q 检索过滤 / 超管 owner 参数过滤 / owner 表单字段仅超管渲染。

mod common;

use common::{DataDir, authed_test_app, create_user};
use lingtai_core::model::NewTranscript;
use lingtai_core::tpointer::content_hash16;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-transcript-ui-bootstrap";

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(k.as_str(), v.as_str());
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn root_hdr(token: &str) -> (String, String) {
    ("authorization".to_string(), format!("Bearer {token}"))
}

/// store 直插 transcript（与 capture 同一写入面——同一 upsert 单点），
/// 返回指针串 `lt:t:<machine>:<session_id>:<hash16>`。
async fn seed_transcript(
    lt: &std::sync::Arc<lingtai_core::Lingtai>,
    owner: &str,
    machine: &str,
    session: &str,
    content: &str,
) -> (String, String) {
    let row = lt
        .store
        .upsert_transcript(&NewTranscript {
            owner: owner.to_string(),
            machine: machine.to_string(),
            project: "proj".to_string(),
            session_id: session.to_string(),
            agent: "claude-code".to_string(),
            content: content.to_string(),
            untrusted: false,
        })
        .await
        .expect("seed transcript");
    let ptr = format!("lt:t:{machine}:{session}:{}", content_hash16(content));
    (row.id, ptr)
}

/// 经 REST 播种带 source 指针的记忆（wire 透传 sources——已在 REST 面
/// 验证）。
async fn seed_memory(app: &axum::Router, token: &str, body: &str, sources: &[String]) -> String {
    let src_json = serde_json::to_string(sources).unwrap();
    let payload = format!(
        r#"{{"body":"{body}","type":"episodic","scope":"personal:default","visibility":"private","sources":{src_json}}}"#
    );
    let resp = req(
        app,
        "POST",
        "/api/memories",
        &[
            root_hdr(token),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        &payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let dto: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    dto["id"].as_str().expect("memory id").to_string()
}

#[tokio::test]
async fn sources_ui_memory_pointer_drilldown() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 源原件（personal），晋升件 sources 带 lt:promote: 指针（后缀=原件 id）
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &[
            root_hdr(BOOTSTRAP),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        r#"{"body":"这是晋升前的个人库原件记忆","type":"semantic","scope":"personal:default","visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let src_id: String = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_str()
        .expect("id")
        .to_string();

    let promote_ptr = format!("lt:promote:{src_id}");
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &[
            root_hdr(BOOTSTRAP),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        &format!(
            r#"{{"body":"这是晋升后的项目库件：架构决策","type":"semantic","scope":"project:alpha","visibility":"team","sources":["{promote_ptr}"]}}"#
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let promoted_id: String = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_str()
        .expect("id")
        .to_string();

    // 晋升件详情页：promote 指针渲染为原件直达链接（hover 语义提示）
    let resp = req(
        &app,
        "GET",
        &format!("/memories/{promoted_id}"),
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains(&format!("href=\"/memories/{}\"", src_id)),
        "promote 指针应链接到原件：{page}"
    );
    assert!(page.contains("晋升来源：个人库原件"), "hover 语义提示在场");

    // 原件详情页可达（链路闭环）
    let resp = req(
        &app,
        "GET",
        &format!("/memories/{src_id}"),
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(body_string(resp).await.contains("晋升前的个人库原件记忆"));
}

#[tokio::test]
async fn transcripts_ui_pointer_drilldown_exact() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let content = "联调会话原文：检索窗口工程已收口，QA 曲线三档全绿";
    let (row_id, ptr) = seed_transcript(&lt, "default", "dev", "sess-ui-1", content).await;
    let mem_id = seed_memory(
        &app,
        BOOTSTRAP,
        "带来源指针的记忆：联调约定沉淀",
        std::slice::from_ref(&ptr),
    )
    .await;

    // 详情页 sources 链接化：指针 → /transcripts/<urlencoded>
    let resp = req(
        &app,
        "GET",
        &format!("/memories/{mem_id}"),
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains(&format!(
            "href=\"/transcripts/{}\"",
            ptr.replace(':', "%3A")
        )),
        "sources 应含下钻链接：{page}"
    );

    // 指针路径（冒号在 path 段合法，不 encode 直取）：200 + 原文 + 元信息
    let resp = req(
        &app,
        "GET",
        &format!("/transcripts/{ptr}"),
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("会话原文"));
    assert!(page.contains("联调会话原文"), "原文应在场：{page}");
    assert!(page.contains("sess-ui-1"));
    assert!(page.contains("default"));

    // 行 id 直读路径：同款 200
    let resp = req(
        &app,
        "GET",
        &format!("/transcripts/{row_id}"),
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(body_string(resp).await.contains("联调会话原文"));
}

#[tokio::test]
async fn transcripts_ui_missing_and_tenant_guard() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_alice = create_user(&app, BOOTSTRAP, "alice").await;

    let (_, ptr) =
        seed_transcript(&lt, "default", "dev", "sess-ui-2", "default 的私有会话原文").await;

    // missing：指针哈希无对应行 → 200 占位（R-M31-3 分层，恒本人语义）
    let missing_ptr = format!("lt:t:dev:no-sess:{}", content_hash16("nothing"));
    let resp = req(
        &app,
        "GET",
        &format!("/transcripts/{missing_ptr}"),
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(body_string(resp).await.contains("指针解析无对应行"));

    // 他人指针：alice 域内解析 default 的指针串 → 无行 → 200 missing 页
    //（UI owner 恒请求者——他人内容不可见且无行可探针，租户收口语义；
    // REST 形态的「他人 owner 参数落 404」在 UI 形态不复存在）
    let resp = req(
        &app,
        "GET",
        &format!("/transcripts/{ptr}"),
        &[root_hdr(&tok_alice)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains("指针解析无对应行"),
        "alice 域内应无行：{page}"
    );
    assert!(!page.contains("default 的私有会话原文"), "内容不得泄漏");
}

#[tokio::test]
async fn transcripts_ui_row_id_guard_and_missing_404() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_alice = create_user(&app, BOOTSTRAP, "alice").await;

    let (row_id, _) =
        seed_transcript(&lt, "default", "dev", "sess-ui-3", "default 的会话原文乙").await;

    // 行 id 直读他人行：404（与无行同文案同码，防探测）
    let resp = req(
        &app,
        "GET",
        &format!("/transcripts/{row_id}"),
        &[root_hdr(&tok_alice)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 不存在的行 id：404 同形
    let resp = req(
        &app,
        "GET",
        "/transcripts/01m8zzzzzzzzzzzzzzzzzzzzzz",
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert!(body_string(resp).await.contains("会话不存在"));
}

/// 列表页 /transcripts（2026-12-01 UI 补全第二批）：行渲染 + 下钻链接 +
/// owner 硬门 + q 检索 + 超管 owner 参数 + 表单字段裁剪。
#[tokio::test]
async fn transcripts_ui_browse_list_filters_and_pager() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_alice = create_user(&app, BOOTSTRAP, "alice").await;

    // default 两条（一条含检索关键词），alice 一条
    let (row_a, _) = seed_transcript(
        &lt,
        "default",
        "dev",
        "sess-list-1",
        "检索关键词甲：性能优化讨论",
    )
    .await;
    let (row_b, _) = seed_transcript(
        &lt,
        "default",
        "dev",
        "sess-list-2",
        "另一段会话：数据库迁移",
    )
    .await;
    let (row_c, _) = seed_transcript(&lt, "alice", "mac", "sess-list-3", "alice 的会话原文").await;

    // 超管：全量三行 + 行下钻链接（at DESC，行集恒同）
    let resp = req(&app, "GET", "/transcripts", &[root_hdr(BOOTSTRAP)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("会话底账"), "页题：{page}");
    for rid in [&row_a, &row_b, &row_c] {
        assert!(
            page.contains(&format!("href=\"/transcripts/{rid}\"")),
            "行下钻链接：{rid}"
        );
    }
    assert!(page.contains("alice 的会话原文"));

    // alice：仅本人行（owner 硬门——default 两行不外泄）
    let resp = req(&app, "GET", "/transcripts", &[root_hdr(&tok_alice)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains(&format!("href=\"/transcripts/{row_c}\"")),
        "本人行在场"
    );
    assert!(!page.contains("性能优化讨论"), "default 行不得泄漏");

    // q 检索过滤（超管）：只含关键词行
    let resp = req(
        &app,
        "GET",
        "/transcripts?q=%E6%80%A7%E8%83%BD%E4%BC%98%E5%8C%96",
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains(&format!("href=\"/transcripts/{row_a}\"")),
        "命中行在场"
    );
    assert!(!page.contains("数据库迁移"), "未命中行不渲染");

    // 超管 owner 参数过滤（REST 同款入参）
    let resp = req(
        &app,
        "GET",
        "/transcripts?owner=alice",
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("alice 的会话原文"));
    assert!(!page.contains("性能优化讨论"));

    // owner 表单字段仅超管/信任态渲染（普通用户被硬门强制本人，输入
    // 无意义故不出现）
    let resp = req(&app, "GET", "/transcripts", &[root_hdr(&tok_alice)], "").await;
    let page = body_string(resp).await;
    assert!(!page.contains("name=\"owner\""), "普通用户无 owner 输入框");
    let resp = req(&app, "GET", "/transcripts", &[root_hdr(BOOTSTRAP)], "").await;
    assert!(
        body_string(resp).await.contains("name=\"owner\""),
        "超管有 owner 输入框"
    );
}
