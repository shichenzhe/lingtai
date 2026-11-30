//! /memories 浏览页集成测试（2026-11-30，oneshot 驱动真实 router；
//! tempdir data_dir；身份源 = bootstrap 超管 + users 表——
//! `authed_test_app` 生产形态）。
//!
//! 覆盖面：scope 三层命名空间视图过滤（personal/project/team 前缀段，
//! M11 尾星语义经 store SQL 下推）；行级可见谓词（非超管只见可见行，
//! 他人 personal 私有行隐身）；type/status 枚举筛选联动；offset 分页
//! 窗口与上一页/下一页链接；ns 非法值 400。

mod common;

use common::{DataDir, authed_test_app, create_user};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 等价入参）。
const BOOTSTRAP: &str = "tok-mem-browse-bootstrap";

/// 任意 method + 头（owned）+ body 的请求（users.rs 同款）。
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

/// 经 REST 直播种子记忆（与 UI 同一写入面；visibility 按场景给值）。
async fn seed(app: &axum::Router, token: &str, body: &str, type_: &str, scope: &str, vis: &str) {
    let payload =
        format!(r#"{{"body":"{body}","type":"{type_}","scope":"{scope}","visibility":"{vis}"}}"#);
    let resp = req(
        app,
        "POST",
        "/api/memories",
        &[
            ("authorization".to_string(), format!("Bearer {token}")),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        &payload,
    )
    .await;
    let status = resp.status();
    let resp_body = body_string(resp).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "seed {scope} 失败: {resp_body}"
    );
}

/// 超管身份头。
fn root_hdr(token: &str) -> (String, String) {
    ("authorization".to_string(), format!("Bearer {token}"))
}

#[tokio::test]
async fn memories_browse_views_filter_and_enum() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 跨三命名空间播种（type/status 各异供筛选联动断言）
    seed(
        &app,
        BOOTSTRAP,
        "个人笔记甲：记录日常测试上下文",
        "semantic",
        "personal:default",
        "private",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "个人笔记乙：记录日常测试上下文",
        "procedural",
        "personal:default",
        "private",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "项目记忆一：alpha 项目的架构决策",
        "semantic",
        "project:alpha",
        "team",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "项目记忆二：alpha 项目的架构决策",
        "episodic",
        "project:alpha",
        "team",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "团队记忆一：eng 团队的发布流程",
        "semantic",
        "team:eng",
        "team",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "团队记忆二：eng 团队的发布流程",
        "procedural",
        "team:eng",
        "team",
    )
    .await;

    // 全部视图：六行齐
    let resp = req(&app, "GET", "/memories", &[root_hdr(BOOTSTRAP)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    for text in [
        "个人笔记甲：记录日常测试上下文",
        "项目记忆一：alpha 项目的架构决策",
        "团队记忆一：eng 团队的发布流程",
    ] {
        assert!(page.contains(text), "全部视图应含 {text}");
    }
    assert!(page.contains("第 1–6 条"), "计数条：{page}");

    // 团队视图：只见 team:eng 两行
    let resp = req(&app, "GET", "/memories?ns=team", &[root_hdr(BOOTSTRAP)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains("团队记忆一：eng 团队的发布流程")
            && page.contains("团队记忆二：eng 团队的发布流程")
    );
    assert!(
        !page.contains("个人笔记甲：记录日常测试上下文"),
        "团队视图不得含 personal 行"
    );
    assert!(
        !page.contains("项目记忆一：alpha 项目的架构决策"),
        "团队视图不得含 project 行"
    );
    assert!(page.contains("第 1–2 条"));

    // 枚举筛选联动：team 视图 + type=semantic 只剩团队记忆一：eng 团队的发布流程
    let resp = req(
        &app,
        "GET",
        "/memories?ns=team&type=semantic",
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("团队记忆一：eng 团队的发布流程"));
    assert!(
        !page.contains("团队记忆二：eng 团队的发布流程"),
        "type 筛选应滤掉 procedural 行"
    );

    // ns 白名单外 → 400（UI 400 页形态）
    let resp = req(
        &app,
        "GET",
        "/memories?ns=bogus",
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(body_string(resp).await.contains("<p class=\"error\">"));
}

#[tokio::test]
async fn memories_browse_row_visibility_for_non_admin() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_alice = create_user(&app, BOOTSTRAP, "alice").await;

    // 超管播：团队可见一条 + default 个人私有一条
    seed(
        &app,
        BOOTSTRAP,
        "团队公开记忆：全员可见的联调约定",
        "semantic",
        "team:eng",
        "team",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "default 私有记忆：仅本人可见的内容",
        "semantic",
        "personal:default",
        "private",
    )
    .await;

    // 非超管 alice：可见团队行；default 私有行被行级谓词隐身
    let resp = req(&app, "GET", "/memories", &[root_hdr(&tok_alice)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains("团队公开记忆：全员可见的联调约定"),
        "alice 应见 team 可见行"
    );
    assert!(
        !page.contains("default 私有记忆：仅本人可见的内容"),
        "他人私有行不得泄漏：{page}"
    );

    // 个人视图：alice 自己的 personal 为空（default 私有行同样不泄漏）
    let resp = req(
        &app,
        "GET",
        "/memories?ns=personal",
        &[root_hdr(&tok_alice)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("该视图暂无记忆。"));
    assert!(!page.contains("default 私有记忆：仅本人可见的内容"));
}

#[tokio::test]
async fn memories_browse_offset_pagination() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    seed(
        &app,
        BOOTSTRAP,
        "分页甲：分页窗口验证用的长文本内容",
        "semantic",
        "personal:default",
        "private",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "分页乙：分页窗口验证用的长文本内容",
        "semantic",
        "personal:default",
        "private",
    )
    .await;
    seed(
        &app,
        BOOTSTRAP,
        "分页丙：分页窗口验证用的长文本内容",
        "semantic",
        "personal:default",
        "private",
    )
    .await;

    // offset=1：窗口 2 行（第 2–3 条），出现上一页链接、无下一页
    let resp = req(
        &app,
        "GET",
        "/memories?offset=1",
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("第 2–3 条"), "offset 计数：{page}");
    assert!(
        page.contains("← 上一页"),
        "上一页链接（offset 归零为无参 /memories）"
    );
    assert!(!page.contains("下一页"), "3 条不足两页，不得出现下一页");

    // offset=3（末页后）：空窗回落提示
    let resp = req(
        &app,
        "GET",
        "/memories?offset=3",
        &[root_hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("已超出末页。"), "空窗提示：{page}");
    assert!(page.contains("该视图暂无记忆。"));
}
