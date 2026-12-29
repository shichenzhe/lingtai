//! 批量审批端点 `POST /api/memories/status-batch`（批 15 A4a）：逐条
//! 复用单条 status 面的门与语义——M51 提案检测/版本链/审计事件随
//! `lt.set_status` 单条路径原样生效（单条语义由 proposals.rs 既有用例
//! 锁定），本文件锁批量面：循环逐条上报互不阻断 / 上限 100 / 空体
//! 校验 / 行级 admin 门。

mod common;

use common::{DataDir, authed_test_app, create_user};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-batch-bootstrap";

async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 落 n 条 pending 记忆（scope 参数化），返回 id 列表。
async fn add_pending(lt: &Arc<Lingtai>, n: usize, scope: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for i in 0..n {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: Some(format!("批量条目 {i}")),
                body: format!("批量审批测试正文 {i}"),
                confidence: 0.5,
                status: MemoryStatus::Pending,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        ids.push(m.id);
    }
    ids
}

/// 批量成功 + 部分失败逐条上报：不存在的 id 记 error，其余照常生效。
#[tokio::test]
async fn batch_approves_and_reports_per_item() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let ids = add_pending(&lt, 2, "personal:default").await;
    let ghost = "01GHOST0000000000000000000".to_string();

    let body = serde_json::json!({
        "ids": [ids[0], ghost, ids[1]],
        "status": "active",
    })
    .to_string();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "批量应 200（部分失败不上 4xx）"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let results = v["results"].as_array().expect("results 数组");
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["id"], ids[0].clone());
    assert_eq!(results[0]["ok"], true, "第一条批准成功");
    assert_eq!(results[1]["id"], ghost);
    assert_eq!(results[1]["ok"], false, "幽灵 id 逐条 error");
    assert_eq!(results[1]["code"], "not_found", "失败项带结构化码");
    assert_eq!(results[2]["ok"], true);

    // 生效验证：两条 active、幽灵不影响其余
    for id in &ids {
        let m = lt.store.get_memory_quiet(id).await.unwrap().unwrap();
        assert_eq!(m.status, MemoryStatus::Active);
    }
}

/// 上限与空体校验：>100 → 400；空 ids → 400。
#[tokio::test]
async fn batch_rejects_over_limit_and_empty() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let ids: Vec<String> = (0..101).map(|i| format!("01B{i:022}")).collect();
    let body = serde_json::json!({ "ids": ids, "status": "active" }).to_string();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "超 100 条应 400");

    let body = serde_json::json!({ "ids": [], "status": "active" }).to_string();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "空 ids 应 400");
}

/// 行级门：普通用户对他人的 personal scope 批量裁决 → 逐条 403 语义
/// （ok=false error=forbidden），不得静默通过。
#[tokio::test]
async fn batch_denies_non_admin_on_foreign_scope() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let alice = create_user(&app, BOOTSTRAP, "alice").await;
    let ids = add_pending(&lt, 1, "personal:bob").await;

    let body = serde_json::json!({ "ids": ids, "status": "active" }).to_string();
    let resp = bearer(&app, &alice, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(resp.status(), StatusCode::OK, "整体 200（逐条上报形态）");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["results"][0]["ok"], false, "越权条目逐条拒绝");
    assert_eq!(v["results"][0]["code"], "forbidden", "越权项带结构化码");
    // 越权不生效
    let m = lt.store.get_memory_quiet(&ids[0]).await.unwrap().unwrap();
    assert_eq!(m.status, MemoryStatus::Pending);
}

/// 建 active 目标行（REST save 恒落 pending → /status 批准；proposals.rs 的
/// `make_target` 同款），返回目标 id。
async fn make_target(app: &axum::Router, body: &str) -> String {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/memories",
        &format!(r#"{{"type":"semantic","body":"{body}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建目标记忆应 201");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let id = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"]
        .as_str()
        .expect("建号响应应含 id")
        .to_string();
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "目标批准转 active 应 200");
    id
}

/// 对目标提一条 edit 提案（提案正文固定），按需先把目标置顶；返回提案行 id。
async fn make_proposal(app: &axum::Router, target: &str, pinned: bool) -> String {
    if pinned {
        let resp = bearer(
            app,
            BOOTSTRAP,
            "PATCH",
            &format!("/api/memories/{target}"),
            r#"{"pinned":true}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    }
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{target}/edit-proposal"),
        r#"{"body":"批量前置条件验证的提案修改内容，长度足够通过校验"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"]
        .as_str()
        .expect("提案响应应含 id")
        .to_string()
}

/// 批量翻转并取回结果体（整体恒 200）。
async fn batch_json(app: &axum::Router, body: &serde_json::Value) -> serde_json::Value {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/memories/status-batch",
        &body.to_string(),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "批量应 200（部分失败不上 4xx）"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn result_of<'a>(v: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    v["results"]
        .as_array()
        .expect("results 数组")
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("结果项应在场：{id}"))
}

/// 批 N 十一级：批量面的知情确认前置条件。带 `expected_target_pinned: false`
/// 时——目标置顶的在途提案逐条 stale（提案留 pending、目标不动）；同批的
/// 普通待审行照常 active（键对非提案条目不生效、不报 invalid）；同批目标
/// 未置顶的在途提案照常应用。不带键时置顶行上的提案照常应用（不带键的
/// 批准与此前逐位相同）。失败项带结构化 `code`。
#[tokio::test]
async fn batch_carries_pinned_precondition_for_proposal_rows_only() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t_pinned = make_target(&app, "批量前置条件·置顶目标的原始正文，长度足够通过校验").await;
    let p_pinned = make_proposal(&app, &t_pinned, true).await;
    let t_plain = make_target(&app, "批量前置条件·普通目标的原始正文，长度足够通过校验").await;
    let p_plain = make_proposal(&app, &t_plain, false).await;
    let plain = add_pending(&lt, 1, "personal:default").await.remove(0);

    let v = batch_json(
        &app,
        &serde_json::json!({
            "ids": [p_pinned, plain, p_plain],
            "status": "active",
            "expected_target_pinned": false,
        }),
    )
    .await;
    let stale = result_of(&v, &p_pinned);
    assert_eq!(stale["ok"], false, "目标置顶的提案逐条失败：{stale}");
    assert_eq!(stale["code"], "stale", "结构化码：{stale}");
    assert!(
        stale["error"]
            .as_str()
            .unwrap()
            .contains("expected unpinned"),
        "文案点明期望：{stale}"
    );
    assert_eq!(
        result_of(&v, &plain)["ok"],
        true,
        "普通待审行照常批准（键对它不生效）"
    );
    assert_eq!(
        result_of(&v, &p_plain)["ok"],
        true,
        "目标未置顶的提案照常应用"
    );

    // 零副作用：置顶目标上的提案留 pending、目标未被改写；另两条已生效
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_pinned)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Pending,
        "提案留 pending"
    );
    let target = lt.store.get_memory_quiet(&t_pinned).await.unwrap().unwrap();
    assert_eq!(
        target.body, "批量前置条件·置顶目标的原始正文，长度足够通过校验",
        "目标未被改写"
    );
    assert!(target.pinned, "置顶位不动");
    assert_eq!(
        lt.store
            .get_memory_quiet(&plain)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "普通待审行已批准"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&t_plain)
            .await
            .unwrap()
            .unwrap()
            .body,
        "批量前置条件验证的提案修改内容，长度足够通过校验",
        "未置顶目标已改写"
    );

    // 不带键：置顶行上的提案照常应用（不带键的批准与此前逐位相同）
    let v = batch_json(
        &app,
        &serde_json::json!({ "ids": [p_pinned], "status": "active" }),
    )
    .await;
    assert_eq!(v["results"][0]["ok"], true, "不带键照常应用：{v}");
    let target = lt.store.get_memory_quiet(&t_pinned).await.unwrap().unwrap();
    assert_eq!(
        target.body, "批量前置条件验证的提案修改内容，长度足够通过校验",
        "置顶目标已被改写"
    );
    assert!(target.pinned, "置顶位保留");

    // 键只对「批准在途提案」生效：把在途提案行置 conflict 的批量带键，键不生效——
    // 提案行转 conflict、目标不动。目标取置顶行：判定若不看目标状态（把非批准的
    // 翻转也当成批准），带键的这条会被拒成 invalid
    let t_c = make_target(
        &app,
        "批量前置条件·非批准翻转目标的原始正文，长度足够通过校验",
    )
    .await;
    let p_c = make_proposal(&app, &t_c, true).await;
    let v = batch_json(
        &app,
        &serde_json::json!({ "ids": [p_c], "status": "conflict", "expected_target_pinned": false }),
    )
    .await;
    assert_eq!(
        result_of(&v, &p_c)["ok"],
        true,
        "非批准的翻转带键：键不生效 {v}"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_c)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Conflict,
        "提案行转 conflict"
    );
    let target = lt.store.get_memory_quiet(&t_c).await.unwrap().unwrap();
    assert_eq!(
        target.body, "批量前置条件·非批准翻转目标的原始正文，长度足够通过校验",
        "目标不动"
    );
}

/// 批 N 十一级：批量面带 `expected_target_pinned: true` = 知情批准置顶行上的提案
/// （Web UI 的知情确认带的就是确认时看到的置顶态）——提案应用、目标改写、置顶位
/// 不动；键的值不是布尔 → 整个请求在提取器上被拒、零副作用。
#[tokio::test]
async fn batch_informed_approval_applies_a_proposal_on_a_pinned_target() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t_pinned = make_target(&app, "批量知情批准·置顶目标的原始正文，长度足够通过校验").await;
    let p_pinned = make_proposal(&app, &t_pinned, true).await;

    // 非布尔：请求在提取器上被拒（与单条面同码），提案与目标都不动
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/memories/status-batch",
        &format!(
            r#"{{"ids":["{}"],"status":"active","expected_target_pinned":"yes"}}"#,
            p_pinned
        ),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "非布尔的期望键 → 422"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_pinned)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Pending,
        "被拒的请求零副作用：提案留 pending"
    );

    let v = batch_json(
        &app,
        &serde_json::json!({
            "ids": [p_pinned],
            "status": "active",
            "expected_target_pinned": true,
        }),
    )
    .await;
    let r = result_of(&v, &p_pinned);
    assert_eq!(r["ok"], true, "知情批准置顶行上的提案：{r}");
    let target = lt.store.get_memory_quiet(&t_pinned).await.unwrap().unwrap();
    assert_eq!(
        target.body, "批量前置条件验证的提案修改内容，长度足够通过校验",
        "目标已改写"
    );
    assert!(target.pinned, "置顶位不动");
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_pinned)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived,
        "提案行已归档（apply 的既有语义：改写目标后提案行归档）"
    );
}

/// 批 N 十一级：判定只在「pending 提案行 × 目标 Active」时成立——非在途的
/// 提案行（指针还在）不算批准，带键也走通用路径：归档的提案行不能直接启用
/// （既有的非法转换），单条面带键仍答 400；conflict 的提案行带键批量启用
/// 照常成功、不会被当成批准重新应用。
#[tokio::test]
async fn non_pending_proposal_rows_take_the_generic_path() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 归档的提案行：批量带键启用 → 通用路径的非法转换
    let t_archived = make_target(
        &app,
        "批量前置条件·归档提案目标的原始正文，长度足够通过校验",
    )
    .await;
    let p_archived = make_proposal(&app, &t_archived, false).await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p_archived}/status"),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "提案驳回 → 200");
    let v = batch_json(
        &app,
        &serde_json::json!({
            "ids": [p_archived],
            "status": "active",
            "expected_target_pinned": false,
        }),
    )
    .await;
    let r = result_of(&v, &p_archived);
    assert_eq!(
        r["ok"], false,
        "归档的提案行不能直接启用，带键也不例外：{v}"
    );
    assert_eq!(r["code"], "illegal_transition", "走的是通用路径：{r}");
    // 两条路径的拒绝同变体、不同文案——apply 事务自己也拒非在途的提案行
    //（「proposal X is not pending」），文案是区分走没走错路的唯一可观察差异
    let err = r["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("cannot become active") && !err.contains("is not pending"),
        "拒绝出自通用路径而不是 apply 事务：{err}"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_archived)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived,
        "提案行不动"
    );
    let target = lt
        .store
        .get_memory_quiet(&t_archived)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        target.body, "批量前置条件·归档提案目标的原始正文，长度足够通过校验",
        "归档过的提案不会被重新应用——目标未被改写"
    );

    // 单条面：带键落通用路径仍答 400（既有语义不变——拒而不静默忽略）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p_archived}/status"),
        r#"{"status":"active","expected_target_pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "单条面带键 → 400");

    // conflict 的提案行（指针还在）：带键批量启用照常成功——不算批准、目标不动
    let t_conflict = make_target(
        &app,
        "批量前置条件·冲突提案目标的原始正文，长度足够通过校验",
    )
    .await;
    let p_conflict = make_proposal(&app, &t_conflict, false).await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p_conflict}/status"),
        r#"{"status":"conflict"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "提案行置冲突 → 200");
    let v = batch_json(
        &app,
        &serde_json::json!({
            "ids": [p_conflict],
            "status": "active",
            "expected_target_pinned": false,
        }),
    )
    .await;
    assert_eq!(
        result_of(&v, &p_conflict)["ok"],
        true,
        "conflict 的提案行启用走通用路径、照常成功：{v}"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_conflict)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "提案行已启用"
    );
    let target = lt
        .store
        .get_memory_quiet(&t_conflict)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        target.body, "批量前置条件·冲突提案目标的原始正文，长度足够通过校验",
        "不算批准——目标未被改写"
    );
}

/// 批量面的提案内容版本前置条件：`expected_proposal_versions` 按 id 给（{id: 版本号}）——
/// 审核之后被改过的提案带旧令牌逐条 `stale`（提案留 pending、目标不动）；同批没改过的提案带
/// 0 照常应用；普通待审行在表里也不受影响；表里没有的提案条目不带前置条件（不带键的批准与
/// 此前逐位相同）；负数 → 整批 400、零副作用（排在负数条目前的普通待审行也不落地）。
#[tokio::test]
async fn batch_carries_the_proposal_version_precondition_per_row() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t_stale = make_target(
        &app,
        "批量版本前置条件·改过的提案目标的原始正文，长度足够通过校验",
    )
    .await;
    let p_stale = make_proposal(&app, &t_stale, false).await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{p_stale}"),
        r#"{"body":"批量版本前置条件·审核之后被改过的提案内容，长度足够通过校验"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "改提案正文 → 200");
    let t_fresh = make_target(
        &app,
        "批量版本前置条件·没改过的提案目标的原始正文，长度足够通过校验",
    )
    .await;
    let p_fresh = make_proposal(&app, &t_fresh, false).await;
    let plain = add_pending(&lt, 1, "personal:default").await.remove(0);

    // 改过的带旧令牌 → stale；没改过的带 0 → 应用；普通行在表里也照常 active
    let v = batch_json(
        &app,
        &serde_json::json!({
            "ids": [p_stale, plain, p_fresh],
            "status": "active",
            "expected_target_pinned": false,
            "expected_proposal_versions": { &p_stale: 0, &p_fresh: 0, &plain: 0 },
        }),
    )
    .await;
    let r = result_of(&v, &p_stale);
    assert_eq!(r["ok"], false, "改过的提案带旧令牌：{r}");
    assert_eq!(
        r["code"], "stale",
        "版本前置条件判负的结构化码是 stale：{r}"
    );
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("changed since review: latest version is 1, expected 0"),
        "文案点名提案与两个号：{r}"
    );
    assert_eq!(
        result_of(&v, &plain)["ok"],
        true,
        "表里的普通行条目不生效：{}",
        result_of(&v, &plain)
    );
    assert_eq!(
        result_of(&v, &p_fresh)["ok"],
        true,
        "没改过的提案带 0 照常应用：{}",
        result_of(&v, &p_fresh)
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_stale)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Pending,
        "改过的提案留 pending"
    );
    let target = lt.store.get_memory_quiet(&t_stale).await.unwrap().unwrap();
    assert_eq!(
        target.body, "批量版本前置条件·改过的提案目标的原始正文，长度足够通过校验",
        "stale 的目标未被改写"
    );
    let target = lt.store.get_memory_quiet(&t_fresh).await.unwrap().unwrap();
    assert_eq!(
        target.body, "批量前置条件验证的提案修改内容，长度足够通过校验",
        "没改过的提案已应用"
    );

    // 表里没有的提案条目不带前置条件：改过的提案不带令牌照常应用（目标拿到改过的正文）
    let v = batch_json(
        &app,
        &serde_json::json!({
            "ids": [p_stale],
            "status": "active",
            "expected_target_pinned": false,
        }),
    )
    .await;
    assert_eq!(
        result_of(&v, &p_stale)["ok"],
        true,
        "不带令牌照常应用：{}",
        result_of(&v, &p_stale)
    );
    let target = lt.store.get_memory_quiet(&t_stale).await.unwrap().unwrap();
    assert_eq!(
        target.body, "批量版本前置条件·审核之后被改过的提案内容，长度足够通过校验",
        "目标拿到改过的正文"
    );

    // 负数 → 整批 400、零副作用（逐条答 invalid 会让前面的条目已经落地）。批里先放一条不在
    // 表里的普通待审行——负数检查若被挪到逐条循环之后，它会先落地成 active
    let t_neg = make_target(
        &app,
        "批量版本前置条件·负数令牌的原始正文，长度足够通过校验",
    )
    .await;
    let p_neg = make_proposal(&app, &t_neg, false).await;
    let plain_neg = add_pending(&lt, 1, "personal:default").await.remove(0);
    let body = serde_json::json!({
        "ids": [plain_neg, p_neg],
        "status": "active",
        "expected_proposal_versions": { &p_neg: -1 },
    })
    .to_string();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "负数 → 整批 400");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(
        text.contains("must be a version number (>= 0), got -1"),
        "{text}"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&p_neg)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Pending,
        "负数的批零副作用：提案留 pending"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&plain_neg)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Pending,
        "负数的批零副作用：排在负数条目前的普通待审行也留 pending——检查在任何条目落地之前"
    );
}
