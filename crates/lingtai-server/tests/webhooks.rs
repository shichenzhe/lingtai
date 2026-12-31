//! M64 webhook 订阅管理面 REST（spec §3）：CRUD 全链 + 校验/门/脱敏/
//! audit。夹具沿 tests/users.rs 生产形态（authed_test_app + oneshot；
//! bootstrap 超管经 POST /api/users 建普通用户验管理门）。audit 核对走
//! `lt.store.list_events_by_kind`（payload **永不含 secret**——事件会经
//! webhook 外发，泄漏面倍增）。

mod common;

use common::{DataDir, authed_test_app, create_user_via_api};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_memory::Lingtai;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-m64-bootstrap";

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

async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut headers = vec![("authorization".to_string(), format!("Bearer {token}"))];
    if !body.is_empty() {
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }
    req(app, method, uri, &headers, body).await
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// 响应正文原文（校验错误只看文案）。
async fn body_text(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// CRUD 全链：创建（secret 一次性可见）→ 列表脱敏 → 部分更新 → 删除
/// 404 收口；audit created 事件 payload 无 secret。
#[tokio::test]
async fn webhook_crud_secret_masking_and_audit() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 创建：secret 服务端生成、响应全量可见（唯一一次）+ secret_tail
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/webhooks",
        r#"{"url":"http://hooks.example/lingtai","kinds":["handoff.*","memory.feedback"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "创建应 201");
    let created = json_body(resp).await;
    let id = created["id"].as_str().unwrap().to_string();
    let secret = created["secret"].as_str().unwrap().to_string();
    assert!(secret.len() >= 32, "服务端生成 32 字节 hex: {secret}");
    assert!(
        created["secret_tail"]
            .as_str()
            .is_some_and(|t| secret.ends_with(t) && t.len() == 4),
        "secret_tail = 尾 4 位"
    );
    assert_eq!(created["enabled"], true);
    assert_eq!(
        created["kinds"],
        serde_json::json!(["handoff.*", "memory.feedback"])
    );

    // 列表：无全量 secret 键、secret_tail 尾 4
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list = json_body(resp).await;
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], id.as_str());
    assert!(arr[0].get("secret").is_none(), "列表不回全量 secret");
    assert_eq!(arr[0]["secret_tail"], created["secret_tail"]);

    // 部分更新：kinds + enabled（url None 不动）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/webhooks/{id}"),
        r#"{"kinds":["memories.*"],"enabled":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let updated = json_body(resp).await;
    assert_eq!(updated["enabled"], false);
    assert_eq!(updated["kinds"], serde_json::json!(["memories.*"]));
    assert_eq!(
        updated["url"], "http://hooks.example/lingtai",
        "None 字段不动"
    );

    // PATCH 不存在行 → 404
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/webhooks/01NOPE",
        r#"{"enabled":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // audit：webhook.created 落库且 payload 无 secret
    let events = lt
        .store
        .list_events_by_kind("webhook.created", 10)
        .await
        .unwrap();
    assert!(!events.is_empty(), "audit 事件落库");
    let raw = events[0].payload.to_string();
    assert!(raw.contains("hooks.example"), "payload 含 url: {raw}");
    assert!(!raw.contains(&secret), "payload 永不含 secret: {raw}");
    let updated_events = lt
        .store
        .list_events_by_kind("webhook.updated", 10)
        .await
        .unwrap();
    assert!(!updated_events.is_empty(), "updated audit 落库");

    // 删除：204 → 再删 404 → 列表空
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        &format!("/api/webhooks/{id}"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        &format!("/api/webhooks/{id}"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    let list = json_body(resp).await;
    assert_eq!(list.as_array().unwrap().len(), 0);
    let deleted_events = lt
        .store
        .list_events_by_kind("webhook.deleted", 10)
        .await
        .unwrap();
    assert!(!deleted_events.is_empty(), "deleted audit 落库");
}

/// 校验面：url scheme / kinds 空条目 / 弱 secret 显式提供 → 400。
#[tokio::test]
async fn webhook_validation_rejects_bad_inputs() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    for (body, why) in [
        (r#"{"url":"ftp://x.example/h"}"#, "非 http(s) scheme"),
        (r#"{"url":""}"#, "空 url"),
        (
            r#"{"url":"http://a.example/h","kinds":[""]}"#,
            "kinds 空条目",
        ),
        (
            r#"{"url":"http://a.example/h","secret":"short"}"#,
            "弱 secret",
        ),
    ] {
        let resp = bearer(&app, BOOTSTRAP, "POST", "/api/webhooks", body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{why} 应 400");
    }
    // 显式给足长 secret → 201（尊重用户密钥）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/webhooks",
        r#"{"url":"http://a.example/h","secret":"user-provided-32-byte-secret!!"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created = json_body(resp).await;
    assert_eq!(created["secret"], "user-provided-32-byte-secret!!");
}

/// kinds 条目的形态约束（与采集面的 kind 共用校验器）：trim 之后含空白或
/// 控制字符 → 400；含 `*` 的条目只接受「前缀.*」一种写法（投递侧只认这一种，
/// 别的写法收下了也永远匹配不上——死订阅）→ 400，正文点名原因；前后空白
/// 照旧 trim 后接受；合法通配与精确 kind 照旧 201，PATCH 同一道门。
#[tokio::test]
async fn webhook_kinds_reject_whitespace_and_malformed_wildcards() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let created = || async { lt.store.list_webhooks().await.unwrap().len() };

    for (kinds, why) in [
        (r#"["hook call"]"#, "中间空白"),
        (
            r#"["hook\u0001call"]"#,
            "控制字符（JSON 转义，裸控制字符在 JSON 解析就被拒）",
        ),
        (r#"["memories*"]"#, "星号不在末尾"),
        (r#"["*.created"]"#, "星号在前"),
        (r#"["a.**"]"#, "两个星号"),
        (r#"["a.*.b"]"#, "星号在中间"),
        (r#"["*"]"#, "单个星号"),
        (r#"[".*"]"#, "空前缀"),
        (r#"["memories..*"]"#, "前缀以点结尾"),
        (r#"["memories.*","memory.created","*.x"]"#, "夹在合法条目里"),
    ] {
        let body = format!(r#"{{"url":"http://a.example/h","kinds":{kinds}}}"#);
        let resp = bearer(&app, BOOTSTRAP, "POST", "/api/webhooks", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "{why} {kinds} 应 400"
        );
        let text = body_text(resp).await;
        if kinds.contains("call") {
            assert!(text.contains("含空白或控制字符"), "{why}：{text:?}");
        } else {
            assert!(text.contains("通配只能写作 前缀.*"), "{why}：{text:?}");
        }
    }
    assert_eq!(created().await, 0, "被拒的请求一条订阅都不建");

    // 文案回显截到 32 个字符（与既有超长那条同款）
    let bad = format!("{}**", "a.b.".repeat(20));
    let body = format!(r#"{{"url":"http://a.example/h","kinds":["{bad}"]}}"#);
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/webhooks", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let text = body_text(resp).await;
    // （正文是 JSON，引号被转义——只比回显的前 32 个字符与省略号）
    let head: String = bad.chars().take(32).collect();
    assert!(
        text.contains(&head) && text.contains('…') && !text.contains(&bad),
        "回显截断：{text:?}"
    );

    // 照旧接受：前后空白 trim 后入库；合法通配与精确 kind
    for (kinds, want) in [
        (r#"[" memory.created "]"#, r#"["memory.created"]"#),
        (r#"[" memories.* "]"#, r#"["memories.*"]"#),
        (
            r#"["memory.created","memories.*","handoff.redirected.*"]"#,
            r#"["memory.created","memories.*","handoff.redirected.*"]"#,
        ),
    ] {
        let body = format!(r#"{{"url":"http://a.example/h","kinds":{kinds}}}"#);
        let resp = bearer(&app, BOOTSTRAP, "POST", "/api/webhooks", &body).await;
        assert_eq!(resp.status(), StatusCode::CREATED, "{kinds}");
        let made = json_body(resp).await;
        assert_eq!(
            made["kinds"],
            serde_json::from_str::<serde_json::Value>(want).unwrap(),
            "{kinds}"
        );
        let id = made["id"].as_str().unwrap().to_string();
        // PATCH 同一道门：坏条目 400、订阅不动
        let resp = bearer(
            &app,
            BOOTSTRAP,
            "PATCH",
            &format!("/api/webhooks/{id}"),
            r#"{"kinds":["memories*"]}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "PATCH {kinds}");
        let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
        let list = json_body(resp).await;
        let row = list
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id.as_str())
            .unwrap();
        let kept: serde_json::Value = serde_json::from_str(kinds).unwrap();
        let kept: Vec<String> = kept
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().trim().to_string())
            .collect();
        assert_eq!(
            row["kinds"],
            serde_json::json!(kept),
            "被拒的 PATCH 不动订阅"
        );
    }
}

/// 管理门：多用户形态普通用户 403（管理面同门——403 体的面名是 `webhooks`）；
/// bootstrap 超管放行。
#[tokio::test]
async fn webhook_management_gate_blocks_non_admin() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let pleb = create_user_via_api(&app, BOOTSTRAP, "m64pleb", false).await;

    // 五条管理路由同门（含回放）。回放路由的请求体先过 Json 提取器再进门（空体会先答 415——
    // 提取器先于 handler 的既有次序，不在本用例的面上），所以给它一个合法的空对象
    for (method, uri, body) in [
        ("GET", "/api/webhooks", ""),
        ("POST", "/api/webhooks", r#"{"url":"http://x.example/h"}"#),
        ("PATCH", "/api/webhooks/01X", r#"{"enabled":false}"#),
        ("DELETE", "/api/webhooks/01X", ""),
        ("POST", "/api/webhooks/01X/replay", r#"{}"#),
    ] {
        let resp = bearer(&app, &pleb, method, uri, body).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "普通用户 {method} {uri} 应 403"
        );
        let v = json_body(resp).await;
        assert_eq!(
            v["error"], "forbidden for scope webhooks as admin",
            "403 体面名 webhooks（{method} {uri}）"
        );
    }
    // bootstrap 超管面照常
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
}

/// 零漂移面：无订阅时 `/api/webhooks` 空列表（新路由对既有部署 additive）。
#[tokio::test]
async fn webhook_empty_list_on_fresh_deploy() {
    let dir = DataDir::new();
    let (app, _lt): (axum::Router, Arc<Lingtai>) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await, serde_json::json!([]));
}

// ---- M72（spec 2026-11-28 §3）：POST /api/webhooks/{id}/replay 四组 ----
// 夹具：生产形态 AppState + 带鉴权 router 同源共享（REST 回放面与
// `webhook_sched::tick` 直调投递面一套状态——common::authed_test_app 与
// tests/webhook_sched.rs test_state 的合体）；client 一律 .no_proxy()
//（watch daemon flaky 教义：系统代理劫持回环测试流量）。

use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_server::AppState;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::webhook_sched::tick;
use lingtai_server::{WebhookCfg, build_router_with_identities};
use lingtai_types::model::NewEvent;
use std::time::Duration;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 回放测试夹具：router（REST 面）与 AppState（tick 面）共享同一 lt。
fn replay_app(dir: &std::path::Path) -> (axum::Router, AppState, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    let state = AppState {
        system_config: Default::default(),
        lt: lt.clone(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        governance: lingtai_server::governance::GovernanceGate::default(),
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let ids = AuthIdentities::db_backed(Some(BOOTSTRAP.into()), lt.clone());
    (
        build_router_with_identities(state.clone(), Some(ids)),
        state,
        lt,
    )
}

/// tick 直调形态配置（interval 不参与；batch 放大一轮吃满历史）。
fn replay_cfg() -> WebhookCfg {
    WebhookCfg {
        interval_secs: 1,
        batch: 50,
        max_attempts: 3,
        backoff_base_secs: 1,
        backoff_cap_secs: 3600,
        disable_after_skips: 3,
    }
}

fn no_proxy_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

/// 落一条 `memories.approved` 事件（kinds 收窄 memories.*——合成
/// webhook.* 审计事件被 kind 过滤，投递断言只对真实事件计）。
async fn append_history(lt: &Arc<Lingtai>, n: u8) -> String {
    lt.store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "dream".into(),
            payload: serde_json::json!({ "n": n }),
        })
        .await
        .unwrap()
}

/// 读订阅当前游标（tests/webhook_sched.rs 同款）。
async fn cursor_of(lt: &Arc<Lingtai>, id: &str) -> String {
    lt.store
        .list_webhooks()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.id == id)
        .map(|w| w.last_delivered_id)
        .unwrap_or_default()
}

/// 建订阅 helper（kinds memories.*），返回订阅 id。
async fn create_sub(app: &axum::Router, url: &str) -> String {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/webhooks",
        &format!(r#"{{"url":"{url}","kinds":["memories.*"]}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建订阅应 201");
    json_body(resp).await["id"].as_str().unwrap().to_string()
}

/// 端点收到的 envelope id 序列（按到达序）。
async fn received_ids(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// 端点收到的 envelope kind 序列（按到达序）。
async fn received_kinds(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// 组 1（spec §3-1）：`after` 缺省回拨最早——建订阅前的历史事件在下一
/// tick 补投（假端点收满）；补投后游标越过全部历史（稳态不再重投）。
#[tokio::test]
async fn replay_default_rewinds_to_earliest_and_backfills_history() {
    let dir = DataDir::new();
    let (app, st, lt) = replay_app(dir.path());
    let server = MockServer::start().await;

    // 三条历史事件先落，再建订阅（游标锚定 h3——历史按 M64 不可达）
    let h1 = append_history(&lt, 1).await;
    let h2 = append_history(&lt, 2).await;
    let h3 = append_history(&lt, 3).await;
    let id = create_sub(&app, &server.uri()).await;
    assert_eq!(cursor_of(&lt, &id).await, h3, "建订阅游标锚定当时末位");

    // 回放（缺省 after）：200 + replayed_from 空（= 最早）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/webhooks/{id}/replay"),
        "{}",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "缺省回放应 200");
    let body = json_body(resp).await;
    assert_eq!(body["replayed_from"], "", "缺省 = 回拨到最早");
    assert!(
        body["note"].as_str().is_some_and(|n| n.contains("补投")),
        "note 言明调度器补投: {body}"
    );
    assert_eq!(cursor_of(&lt, &id).await, "", "游标回拨到空串（从头）");

    // 下一 tick：假端点收满三条历史（时序 = id 升序）
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let client = no_proxy_client();
    tick(&st, &client, &replay_cfg(), 1000).await.unwrap();
    assert_eq!(
        received_ids(&server).await,
        vec![h1.clone(), h2.clone(), h3.clone()]
    );

    // 游标已越过全部历史（含被 kind 过滤的 webhook.* 审计事件）；稳态
    // 第二轮零新投（at-least-once 补投一次收口）
    let cursor = cursor_of(&lt, &id).await;
    assert!(cursor > h3, "游标越过末位历史（含过滤事件照推）: {cursor}");
    tick(&st, &client, &replay_cfg(), 1100).await.unwrap();
    assert_eq!(received_ids(&server).await.len(), 3, "稳态第二轮零新投");
}

/// 组 2（spec §3-2）：指定 `after`——只补投该事件**之后**的事件（h1 本身
/// 不重投）。
#[tokio::test]
async fn replay_after_delivers_only_events_after_anchor() {
    let dir = DataDir::new();
    let (app, st, lt) = replay_app(dir.path());
    let server = MockServer::start().await;

    let h1 = append_history(&lt, 1).await;
    let h2 = append_history(&lt, 2).await;
    let h3 = append_history(&lt, 3).await;
    let id = create_sub(&app, &server.uri()).await;

    // 回放锚定 h1：replayed_from 回显 + 游标 = h1
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/webhooks/{id}/replay"),
        &format!(r#"{{"after":"{h1}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["replayed_from"], h1.as_str());
    assert_eq!(cursor_of(&lt, &id).await, h1, "游标回拨到锚点");

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    tick(&st, &no_proxy_client(), &replay_cfg(), 1000)
        .await
        .unwrap();
    // 恰补 h2/h3——h1 本身不重投，webhook.* 审计被 kinds 过滤
    assert_eq!(received_ids(&server).await, vec![h2, h3]);
}

/// 组 3（spec §3-3）：非法 after（不存在的 ULID）400；禁用订阅 409；门
/// 403（users 族同门）；404 沿既有面。
#[tokio::test]
async fn replay_rejects_unknown_after_disabled_sub_and_non_admin() {
    let dir = DataDir::new();
    let (app, _st, lt) = replay_app(dir.path());

    // 404 沿既有面（行不存在）
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/webhooks/01NOPE/replay", "{}").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "未知 id 404");

    let id = create_sub(&app, "http://hooks.example/lingtai").await;

    // 非法 after：不存在（且其后无事件）→ 400，错误体言明 after
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/webhooks/{id}/replay"),
        r#"{"after":"7ZZZZZZZZZZZZZZZZZZZZZZZZZ"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "非法 after 400");
    let err = json_body(resp).await["error"].as_str().unwrap().to_string();
    assert!(err.contains("after"), "错误体言明 after: {err}");

    // 合法 after（在场且其后有事件）放行 200——反证 400 是存在性判定
    // 而非一律拒（探测语义：after 在场**或其后有事件**即过）
    let e1 = append_history(&lt, 1).await;
    let _e2 = append_history(&lt, 2).await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/webhooks/{id}/replay"),
        &format!(r#"{{"after":"{e1}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "在场 after 放行");

    // 禁用订阅 → 409，错误体言明先 PATCH enabled=true
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/webhooks/{id}"),
        r#"{"enabled":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/webhooks/{id}/replay"),
        "{}",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "禁用订阅 409");
    let err = json_body(resp).await["error"].as_str().unwrap().to_string();
    assert!(
        err.contains("enabled=true"),
        "错误体言明先 PATCH enabled=true: {err}"
    );

    // 门：多用户形态普通用户 403（users 族同门，先于 404/409）
    let pleb = create_user_via_api(&app, BOOTSTRAP, "m72pleb", false).await;
    let resp = bearer(
        &app,
        &pleb,
        "POST",
        &format!("/api/webhooks/{id}/replay"),
        "{}",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "普通用户 replay 403");
}

/// 组 4（spec §3-4）：审计 `webhook.replayed` payload 三键
/// （webhook_id/url/after），永不含 secret（M64 审计族铁则）。
#[tokio::test]
async fn replay_audits_webhook_replayed_event() {
    let dir = DataDir::new();
    let (app, _st, lt) = replay_app(dir.path());

    let h1 = append_history(&lt, 1).await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/webhooks",
        r#"{"url":"http://hooks.example/lingtai","kinds":["memories.*"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created = json_body(resp).await;
    let id = created["id"].as_str().unwrap().to_string();
    let secret = created["secret"].as_str().unwrap().to_string();

    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/webhooks/{id}/replay"),
        &format!(r#"{{"after":"{h1}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let events = lt
        .store
        .list_events_by_kind("webhook.replayed", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "webhook.replayed 恰一条");
    assert_eq!(events[0].payload["webhook_id"], id.as_str());
    assert_eq!(events[0].payload["url"], "http://hooks.example/lingtai");
    assert_eq!(events[0].payload["after"], h1.as_str());
    let raw = events[0].payload.to_string();
    assert!(!raw.contains(&secret), "payload 永不含 secret: {raw}");
}

/// （M95-T3）GET /api/events：事件游标增量读 REST 面——webhook 投递面
/// [`StoreBackend::list_events_since`] 同一游标原语的 REST 形态（rest
/// 网关订阅 listen 的数据源）。锁：ASC 升序 + after 增量 + limit 钳制
/// + next 批末锚 + payload 元数据透传 + 未鉴权 401 负面。
///
/// Minor-3：库播种 505 行（> 钳上限 500）——上限钳只有行数超限才可辨
/// （3 行库上 len==3 在钳/无钳下同过，断言空洞）。
#[tokio::test]
async fn events_cursor_read_after_limit_clamp_and_auth_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let a = append_history(&lt, 1).await;
    let b = lt
        .store
        .append_event(&NewEvent {
            kind: "memory.edit_applied".into(),
            actor: "gate".into(),
            payload: serde_json::json!({
                "proposal_id": "01PROPPROPPROPPROPPROPPROP",
                "target_id": "m1",
                "actor": "gate",
            }),
        })
        .await
        .unwrap();
    // 再播 503 行 filler（总 505 > 500——上限钳可辨；单调 ULID 保证升序）
    for i in 0..503u32 {
        lt.store
            .append_event(&NewEvent {
                kind: "memories.approved".into(),
                actor: "dream".into(),
                payload: serde_json::json!({ "n": i }),
            })
            .await
            .unwrap();
    }
    // 期望序号取自 store 直读（测试自证基准——与端点同原语非同代码）
    let all = lt.store.list_events_since("", 1000).await.unwrap();
    assert_eq!(all.len(), 505, "播种总量自检");
    let tail = all.last().map(|e| e.id.clone()).unwrap();

    // 未鉴权 → 401（authed 恒可读的负向面——payload 为元数据非正文，
    // 但事件流本身仍不过未鉴权门）
    let resp = req(&app, "GET", "/api/events", &[], "").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 缺省（limit 缺省 100）：恰前 100 条 ASC，next = 第 100 条 id
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/events", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let evs = v["events"].as_array().expect("events 数组");
    assert_eq!(evs.len(), 100, "缺省 limit 100：{v}");
    assert_eq!(evs[0]["id"], serde_json::json!(a), "ASC 升序");
    assert_eq!(evs[0]["kind"], serde_json::json!("memories.approved"));
    assert_eq!(evs[0]["actor"], serde_json::json!("dream"));
    assert_eq!(
        evs[1]["payload"]["target_id"],
        serde_json::json!("m1"),
        "payload 元数据透传"
    );
    assert_eq!(
        v["next"],
        serde_json::json!(all[99].id),
        "next = 批末（第 100 条）id"
    );

    // after=<a>&limit=2：增量 2 条（b 与其后），next = 批末 id
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/events?after={a}&limit=2"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let evs = v["events"].as_array().expect("events 数组");
    assert_eq!(evs.len(), 2, "after 增量恰 2 条：{v}");
    assert_eq!(evs[0]["id"], serde_json::json!(b));
    assert_eq!(evs[1]["id"], serde_json::json!(all[2].id));
    assert_eq!(v["next"], serde_json::json!(all[2].id));

    // limit=0 钳 [1,500] 下限 → 1：恰 1 条
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/events?limit=0", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        v["events"].as_array().expect("events 数组").len(),
        1,
        "limit=0 钳 1：{v}"
    );

    // limit=999 → 钳 500：库 505 行实回恰 500 条（真上限钳——行数超限
    // 才可辨），next = 第 500 条 id（非全量尾）
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/events?limit=999", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let evs = v["events"].as_array().expect("events 数组");
    assert_eq!(evs.len(), 500, "limit=999 钳 500（库 505 行实回 500）：{v}");
    assert_eq!(evs[499]["id"], serde_json::json!(all[499].id));
    assert_ne!(
        v["next"],
        serde_json::json!(tail),
        "next 停在第 500 条（存量未截断完）"
    );
}

/// （M95 终审 R-M95-F-1）events 路由 kind 白名单 + payload 白名单投影：
/// 播种一条 `memory.feedback` 事件（payload 携 `query` 检索原文——用户
/// 输入）+ 一条白名单内 kind 的事件 → 路由只见白名单内 kind 行，且 payload 无白名单外
/// 键（query/pipeline/reason 等不出路由）；`next` = 原始批批末 id（kind
/// 过滤不回退游标——webhook 投递面同款，游标推进恒覆盖全事件）。
#[tokio::test]
async fn events_route_filters_kinds_and_projects_payload_allowlist() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let approved_id = lt
        .store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "dream".into(),
            payload: serde_json::json!({
                "memory_id": "m9",
                "pipeline": "encode",
                "reason": "auto: encode",
            }),
        })
        .await
        .unwrap();
    let feedback_id = lt
        .store
        .append_event(&NewEvent {
            kind: "memory.feedback".into(),
            actor: "bob".into(),
            payload: serde_json::json!({
                "memory_id": "m9",
                "signal": "adopted",
                "query": "敏感检索词",
            }),
        })
        .await
        .unwrap();

    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/events", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    // kind 白名单：feedback 行不出路由，恰白名单内一条
    let evs = v["events"].as_array().expect("events 数组");
    assert_eq!(evs.len(), 1, "feedback 行被 kind 白名单滤出：{v}");
    assert_eq!(evs[0]["id"], serde_json::json!(approved_id));
    assert_eq!(evs[0]["kind"], serde_json::json!("memories.approved"));
    // payload 白名单投影：memory_id 在场；pipeline/reason 白名单外不出路由
    assert_eq!(
        evs[0]["payload"]["memory_id"],
        serde_json::json!("m9"),
        "白名单键 memory_id 保留"
    );
    let payload_str = serde_json::to_string(&evs[0]["payload"]).unwrap();
    assert!(
        !payload_str.contains("pipeline") && !payload_str.contains("reason"),
        "白名单外键（pipeline/reason）不出路由：{payload_str}"
    );
    // 全响应面无 query 键、无检索原文（kind 滤 + 投影双保险后仍复锁——
    // 跨租户泄露面收敛的最终锚）
    let body_str = serde_json::to_string(&v).unwrap();
    assert!(
        !body_str.contains("敏感检索词"),
        "feedback 的 query 检索原文不出路由：{body_str}"
    );
    // 游标推进仍全事件：next = 原始批批末（feedback 行 id），非被滤尾
    assert_eq!(
        v["next"],
        serde_json::json!(feedback_id),
        "next = 原始批批末 id（kind 过滤不回退游标）：{v}"
    );
}

/// 回滚落的 `memories.rolled_back` 事件经 `memories.*` 通配订阅
/// 投递——信封 kind 与 payload 四键都是原始值（不做 `/api/events` 的 id 键
/// 投影）。行与归档都在建订阅之前：投递面只该收到回滚这一条。
#[tokio::test]
async fn rollback_event_is_delivered_with_full_payload() {
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    let dir = DataDir::new();
    let (app, st, lt) = replay_app(dir.path());
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:default".into(),
            title: None,
            body: "回滚经订阅投递的夹具正文，长度足够".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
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
    lt.set_status(
        &m.id,
        MemoryStatus::Archived,
        "human:alice",
        "人工归档",
        None,
    )
    .await
    .unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    create_sub(&app, &server.uri()).await;

    lt.rollback(&m.id, 1, "human:bob").await.unwrap();
    let client = no_proxy_client();
    tick(&st, &client, &replay_cfg(), 1000).await.unwrap();

    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1, "订阅之后的回滚事件恰一条");
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body["kind"], serde_json::json!("memories.rolled_back"));
    assert_eq!(body["actor"], serde_json::json!("human:bob"));
    assert_eq!(
        body["payload"],
        serde_json::json!({
            "memory_id": m.id,
            "version_no": 1,
            "from_status": "archived",
            "to_status": "active",
        }),
        "接收方拿到原始 payload（四键）"
    );
    assert_eq!(
        reqs[0]
            .headers
            .get("x-lingtai-event")
            .map(|v| v.to_str().unwrap()),
        Some("memories.rolled_back"),
        "事件头是回滚 kind"
    );
}

/// 通配订阅按点分界（spec 2026-12-22-webhook-wildcard-dot §二-1）：订阅 `memories.*`
/// 的端点只收 `memories.` 开头的 kind——经采集面落库的 `memories2.custom`（首段不在域表里，
/// 采集面照收）不再被字符串前缀带进来；被过滤的那条游标照推。
#[tokio::test]
async fn wildcard_subscription_stops_at_the_dot_boundary() {
    let dir = DataDir::new();
    let (app, st, lt) = replay_app(dir.path());
    let server = MockServer::start().await;
    let id = create_sub(&app, &server.uri()).await;

    let kept = append_history(&lt, 1).await; // memories.approved
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/capture",
        r#"{"kind":"memories2.custom","payload":{"n":1}}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::NO_CONTENT,
        "采集面照收首段不在域表里的自定义 kind"
    );

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    tick(&st, &no_proxy_client(), &replay_cfg(), 1000)
        .await
        .unwrap();

    assert_eq!(
        received_kinds(&server).await,
        vec!["memories.approved".to_string()],
        "前缀之后不是点的 kind 不投给 memories.*"
    );
    assert!(
        cursor_of(&lt, &id).await > kept,
        "游标越过被过滤的那条（照推）"
    );
}

/// 点结尾条目（kinds=["memories."]，无星）过创建校验、原样存回，按精确
/// kind 匹配投递：只吃 kind 恰为 `memories.` 的行，同域更长 kind 照滤、
/// 游标照推（`memories.*` 通配吃 `memories.` 的那半边在 webhook_sched
/// 单测）。`memories.` 直落 store——采集面保留域拦首段 memories 的冒写，
/// 点后为空的形态也拦。
#[tokio::test]
async fn trailing_dot_kinds_entry_is_exact_match_end_to_end() {
    let dir = DataDir::new();
    let (app, st, lt) = replay_app(dir.path());
    let server = MockServer::start().await;

    // 创建：点结尾条目不含星、走精确分支，kinds 校验不拒
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/webhooks",
        &format!(r#"{{"url":"{}","kinds":["memories."]}}"#, server.uri()),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "点结尾条目过 kinds 校验"
    );
    let id = json_body(resp).await["id"].as_str().unwrap().to_string();

    // kinds 原样存回（列表面读回）
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    let row = json_body(resp)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"].as_str() == Some(id.as_str()))
        .cloned()
        .unwrap();
    assert_eq!(
        row["kinds"],
        serde_json::json!(["memories."]),
        "kinds 原样存回"
    );

    let filtered = append_history(&lt, 2).await; // memories.approved：应被滤掉（在前）
    lt.store
        .append_event(&NewEvent {
            kind: "memories.".into(),
            actor: "dream".into(),
            payload: serde_json::json!({ "n": 1 }),
        })
        .await
        .unwrap();
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    tick(&st, &no_proxy_client(), &replay_cfg(), 1000)
        .await
        .unwrap();

    assert_eq!(
        received_kinds(&server).await,
        vec!["memories.".to_string()],
        "精确条目只吃 kind 恰为 memories. 的事件"
    );
    assert!(cursor_of(&lt, &id).await > filtered, "被滤掉的那条游标照推");
}
