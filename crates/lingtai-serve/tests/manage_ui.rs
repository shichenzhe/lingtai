//! /webhooks 订阅管理页 + /review 矛盾裁决队列 UI 集成测试（2026-12-01）。
//!
//! 覆盖面：webhooks 门（user_management_denied 超管门）/建订阅 secret
//! 一次性显示（R-M64-4）/toggle 翻转/replay 游标回拨/删除/非法 url 与
//! 弱 secret 400；conflicts 队列渲染（open 行 + confirm/dismiss 按钮）/
//! confirm keep 侧裁决记忆状态迁移（弃侧 archived、保留侧 active）/
//! dismiss 误报恢复 active / 越权 404 同形。

mod common;

use common::{DataDir, authed_test_app, create_user};
use lingtai_core::model::{ConflictKind, MemoryStatus, NewConflict, NewMemory};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-manage-ui-bootstrap";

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

fn hdr(token: &str) -> (String, String) {
    ("authorization".to_string(), format!("Bearer {token}"))
}

fn form_hdr() -> (String, String) {
    (
        "content-type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    )
}

#[tokio::test]
async fn webhooks_ui_crud_replay_and_gates() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 空态（门 = user_management_denied 超管门——请求带 bootstrap 身份）
    let resp = req(&app, "GET", "/webhooks", &[hdr(BOOTSTRAP)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(body_string(resp).await.contains("暂无订阅。"));

    // 建（服务端生成 secret）→ 结果页一次性显示 secret 全量
    let resp = req(
        &app,
        "POST",
        "/ui/webhooks",
        &[hdr(BOOTSTRAP), form_hdr()],
        "url=https%3A%2F%2Fexample.invalid%2Fhook&kinds=memories.approved%2Cdream.%2A&secret=",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "创建结果页（不走 303）");
    let page = body_string(resp).await;
    assert!(page.contains("仅此一次显示"), "secret 一次性横幅：{page}");
    let secret_line = page
        .split("仅此一次显示，请立即保存</b>）：<code>")
        .nth(1)
        .and_then(|s| s.split("</code>").next())
        .expect("secret code 段")
        .to_string();
    assert!(
        secret_line.chars().count() >= 32,
        "服务端生成 64 hex：{secret_line}"
    );

    // 列表：url + 尾 4 位（脱敏——不全量回显）
    let resp = req(&app, "GET", "/webhooks", &[hdr(BOOTSTRAP)], "").await;
    let page = body_string(resp).await;
    assert!(page.contains("example.invalid/hook"));
    let tail = &secret_line[secret_line.len() - 4..];
    assert!(
        page.contains(&format!("…{tail}")),
        "尾 4 位脱敏显示：{tail}"
    );
    assert!(!page.contains(&secret_line), "全量 secret 不得在管理面回显");

    // toggle：启用 → 停用（303 + 页面 ✗）；wid 从 store 直取（免 HTML 提取）
    let wid = {
        let rows = lt.store.list_webhooks().await.unwrap();
        assert_eq!(rows.len(), 1, "恰一条订阅");
        rows[0].id.clone()
    };
    let resp = req(
        &app,
        "POST",
        &format!("/ui/webhooks/{wid}/toggle"),
        &[hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(&app, "GET", "/webhooks", &[hdr(BOOTSTRAP)], "").await;
    assert!(body_string(resp).await.contains("✗"));

    // replay（after 可空 = 全量回放）
    let resp = req(
        &app,
        "POST",
        &format!("/ui/webhooks/{wid}/replay"),
        &[hdr(BOOTSTRAP), form_hdr()],
        "after=",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    // 非法 url / 弱 secret：400
    let resp = req(
        &app,
        "POST",
        "/ui/webhooks",
        &[hdr(BOOTSTRAP), form_hdr()],
        "url=ftp%3A%2F%2Fbad&secret=",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = req(
        &app,
        "POST",
        "/ui/webhooks",
        &[hdr(BOOTSTRAP), form_hdr()],
        "url=https%3A%2F%2Fok.invalid%2Fh&secret=short",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 删除 → 空态
    let resp = req(
        &app,
        "POST",
        &format!("/ui/webhooks/{wid}/delete"),
        &[hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let page = body_string(req(&app, "GET", "/webhooks", &[hdr(BOOTSTRAP)], "").await).await;
    assert!(page.contains("暂无订阅。"));
}

#[tokio::test]
async fn conflicts_ui_resolve_flow() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_alice = create_user(&app, BOOTSTRAP, "alice").await;

    // alice 库：在场记忆（active）+ 被质疑记忆（Conflict 态）+ open 队列行
    let kept = lt
        .store
        .add_memory(&NewMemory {
            type_: lingtai_core::model::MemoryType::Semantic,
            scope: "personal:alice".into(),
            title: Some("在场侧：保留的旧结论".into()),
            body: "在场侧记忆正文：保留的旧结论内容".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
        })
        .await
        .unwrap();
    let doubted = lt
        .store
        .add_memory(&NewMemory {
            type_: lingtai_core::model::MemoryType::Semantic,
            scope: "personal:alice".into(),
            title: Some("被质疑侧：新结论".into()),
            body: "被质疑侧记忆正文：新结论内容".into(),
            confidence: 0.6,
            status: MemoryStatus::Conflict,
            tags: vec![],
            sources: vec![],
            expires_at: None,
        })
        .await
        .unwrap();
    let rec = lt
        .store
        .insert_conflict(&NewConflict {
            owner: "alice".into(),
            kind: ConflictKind::OnWriteSuspect,
            left_id: kept.id.clone(),
            right_id: Some(doubted.id.clone()),
            evidence: Some("两条记忆状态互斥（测试播种）".into()),
        })
        .await
        .unwrap();

    // alice /review：队列行在场 + 三枚裁决按钮
    let resp = req(&app, "GET", "/review", &[hdr(&tok_alice)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("人工裁决队列"), "队列段：{page}");
    assert!(page.contains("确认·留左") && page.contains("误报驳回"));

    // bob（无关人）/review 队列不含 alice 行（owner 门）——bob 无本人行
    let tok_bob = create_user(&app, BOOTSTRAP, "bob").await;
    let resp = req(&app, "GET", "/review", &[hdr(&tok_bob)], "").await;
    let page_bob = body_string(resp).await;
    assert!(!page_bob.contains(&rec.id), "他人队列行不得泄漏");

    // confirm keep=left（alice）：303 → right（被质疑侧）archived、
    // left 保持 active、队列行 resolved
    let resp = req(
        &app,
        "POST",
        &format!("/ui/conflicts/{}/resolve", rec.id),
        &[hdr(&tok_alice), form_hdr()],
        "action=confirm&keep=left",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let right_after = lt.store.get_memory(&doubted.id).await.unwrap().unwrap();
    assert_eq!(right_after.status, MemoryStatus::Archived, "弃侧归档");
    let left_after = lt.store.get_memory(&kept.id).await.unwrap().unwrap();
    assert_eq!(left_after.status, MemoryStatus::Active, "保留侧在场");
    let rec_after = lt.store.get_conflict(&rec.id).await.unwrap().unwrap();
    assert_eq!(
        rec_after.status,
        lingtai_core::model::ConflictStatus::Resolved
    );

    // dismiss 流：新播种单侧队列行（audit unverifiable：conflict 记忆
    // 误报）→ dismiss → 记忆恢复 active、行 dismissed
    let false_positive = lt
        .store
        .add_memory(&NewMemory {
            type_: lingtai_core::model::MemoryType::Semantic,
            scope: "personal:alice".into(),
            title: Some("误报的记忆".into()),
            body: "误报记忆正文：本应保持 active".into(),
            confidence: 0.6,
            status: MemoryStatus::Conflict,
            tags: vec![],
            sources: vec![],
            expires_at: None,
        })
        .await
        .unwrap();
    let rec2 = lt
        .store
        .insert_conflict(&NewConflict {
            owner: "alice".into(),
            kind: ConflictKind::AuditUnverifiable,
            left_id: false_positive.id.clone(),
            right_id: None,
            evidence: None,
        })
        .await
        .unwrap();
    let resp = req(
        &app,
        "POST",
        &format!("/ui/conflicts/{}/resolve", rec2.id),
        &[hdr(&tok_alice), form_hdr()],
        "action=dismiss",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let fp_after = lt
        .store
        .get_memory(&false_positive.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fp_after.status, MemoryStatus::Active, "误报恢复 active");
    let rec2_after = lt.store.get_conflict(&rec2.id).await.unwrap().unwrap();
    assert_eq!(
        rec2_after.status,
        lingtai_core::model::ConflictStatus::Dismissed
    );

    // bob 裁决 alice 的行：404 同形（越权与无行不区分）
    let resp = req(
        &app,
        "POST",
        &format!("/ui/conflicts/{}/resolve", rec.id),
        &[hdr(&tok_bob), form_hdr()],
        "action=dismiss",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

/// kinds 混合归一（2026-12-01 第三批）：复选框族（重复 kinds 参数）+
/// 精确文本框（逗号分隔）两源 → 去重保序落库。
#[tokio::test]
async fn webhooks_ui_kinds_checkbox_and_text_merge() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 两复选（dream.* / user.*）+ 文本（memories.approved,dream.* 重复）→
    // dream.* 只留一份，保序：复选在前文本在后
    let resp = req(
        &app,
        "POST",
        "/ui/webhooks",
        &[hdr(BOOTSTRAP), form_hdr()],
        "url=https%3A%2F%2Fmerge.invalid%2Fhook&kinds=dream.*&kinds=user.*&kinds=memories.approved%2Cdream.*&secret=",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let rows = lt.store.list_webhooks().await.unwrap();
    assert_eq!(rows.len(), 1, "恰一条订阅");
    assert_eq!(
        rows[0].kinds,
        vec![
            "dream.*".to_string(),
            "user.*".to_string(),
            "memories.approved".to_string()
        ],
        "混合归一去重保序：{:?}",
        rows[0].kinds
    );

    // 建订阅表单渲染面：族复选框组在场（中文主位标签）
    let resp = req(&app, "GET", "/webhooks", &[hdr(BOOTSTRAP)], "").await;
    let page = body_string(resp).await;
    assert!(
        page.contains("type=\"checkbox\" name=\"kinds\" value=\"dream.*\""),
        "族复选框在场：{page}"
    );
    assert!(page.contains("提炼管道（dream.*）"), "中文主位标签");
}
