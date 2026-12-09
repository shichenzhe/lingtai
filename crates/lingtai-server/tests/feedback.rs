//! M52 REST 反馈面（spec §2）：采集门/错误码 + summary 聚合正确性。
//! 夹具沿 tests/proposals.rs（authed_test_app 生产形态 + oneshot）与
//! tests/users.rs 建号链路（bootstrap 超管 POST /api/users 拿普通用户
//! token）。事件行核对走 `lt.store.list_events_by_kind`（at DESC——单事件
//! 场景行无歧义；payload 三键 memory_id/signal/query，query 缺省 null）。

mod common;

use common::{DataDir, authed_test_app, create_user_via_api};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORY_FEEDBACK;
use lingtai_server::{AppState, build_router};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参；身份恒 "default"）。
const BOOTSTRAP: &str = "tok-m52-bootstrap";

/// 任意 method + 头（owned）+ body 的请求（tests/users.rs 同款）。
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

/// Bearer token + JSON body 请求（有 body 自动补 content-type）。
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

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 建语义记忆（scope None = 调用者本人 personal 缺省）。反馈门只看在场 +
/// Reader 角色（状态无关），无需批准转 active。
async fn make_memory(app: &axum::Router, token: &str, scope: Option<&str>) -> String {
    let body = match scope {
        Some(s) => {
            format!(r#"{{"type":"semantic","body":"反馈聚合测试用的目标记忆正文","scope":"{s}"}}"#)
        }
        None => r#"{"type":"semantic","body":"反馈聚合测试用的目标记忆正文"}"#.to_string(),
    };
    let resp = bearer(app, token, "POST", "/api/memories", &body).await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建目标记忆应 201");
    json_body(resp).await["id"]
        .as_str()
        .expect("建记忆响应应含 id")
        .to_string()
}

/// 记一条反馈信号（默认超管身份）。
async fn fb(app: &axum::Router, memory_id: &str, signal: &str, query: Option<&str>) {
    let body = match query {
        Some(q) => {
            format!(r#"{{"memory_id":"{memory_id}","signal":"{signal}","query":"{q}"}}"#)
        }
        None => format!(r#"{{"memory_id":"{memory_id}","signal":"{signal}"}}"#),
    };
    let resp = bearer(app, BOOTSTRAP, "POST", "/api/feedback", &body).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "反馈 {signal}@{memory_id} 应 200"
    );
}

/// 该 kind 的全部事件行（at DESC, id ASC）。
async fn feedback_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind(EVENT_MEMORY_FEEDBACK, 10_000)
        .await
        .unwrap()
}

/// 查询串百分号编码（tests/serve.rs urlencode 同款——RFC3339 的 `:` 与
/// scope 的 `:` 都要编码后进 URI）。
fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---- 断言 1：采集 happy path——200 {"recorded":true} + 事件行 payload ----

#[tokio::test]
async fn collect_happy_path_records_event() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_memory(&app, BOOTSTRAP, None).await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/feedback",
        &format!(r#"{{"memory_id":"{t}","signal":"adopted","query":"rust 异步检索"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "超管反馈应 200");
    assert_eq!(
        resp.headers().get("x-lingtai-storage").unwrap(),
        "sqlite",
        "路由进 api 子树——storage 头中间件覆盖反馈端点"
    );
    let v = json_body(resp).await;
    assert_eq!(v, serde_json::json!({"recorded": true}), "响应体 recorded");

    let ev = feedback_events(&lt).await;
    assert_eq!(ev.len(), 1, "恰好一条反馈事件");
    assert_eq!(ev[0].kind, EVENT_MEMORY_FEEDBACK);
    assert_eq!(
        ev[0].actor, "human:default",
        "有身份模式 actor 以 token 为准"
    );
    // 五键（spec 2026-12-08-exposure-signals：rank/source 溯源键常驻，
    // 缺省 null/"manual"）
    assert_eq!(ev[0].payload.as_object().unwrap().len(), 5, "payload 五键");
    assert_eq!(ev[0].payload["memory_id"], t);
    assert_eq!(ev[0].payload["signal"], "adopted");
    assert_eq!(ev[0].payload["query"], "rust 异步检索");
    assert_eq!(ev[0].payload["rank"], serde_json::Value::Null);
    assert_eq!(ev[0].payload["source"], "manual");
}

// ---- 断言 2：校验矩阵——404 / 枚举 400 / serde 缺键 400（门序 400 先于 404） ----

#[tokio::test]
async fn collect_validation_matrix() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_memory(&app, BOOTSTRAP, None).await;

    // 缺目标 memory_id（在场兜底）→ 404
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/feedback",
        r#"{"memory_id":"01NOSUCHTARGET0000000000000A","signal":"adopted"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "缺目标 → 404");
    assert!(
        body_string(resp)
            .await
            .contains("01NOSUCHTARGET0000000000000A"),
        "404 体回显目标 id"
    );

    // 非法 signal → 400（体指明两枚举值）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/feedback",
        &format!(r#"{{"memory_id":"{t}","signal":"meh"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "非法 signal → 400");
    let b = body_string(resp).await;
    assert!(
        b.contains("adopted") && b.contains("rejected"),
        "400 体指明枚举：{b}"
    );

    // 门序锁定：非法 signal + 缺目标 → 400（枚举校验先于在场 404）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/feedback",
        r#"{"memory_id":"01NOSUCHTARGET0000000000000A","signal":"meh"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "枚举 400 先于 get 404"
    );

    // 缺 memory_id 键（serde）→ 400
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/feedback",
        r#"{"signal":"adopted"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "缺 memory_id → 400");

    // 缺 signal 键（serde）→ 400
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/feedback",
        &format!(r#"{{"memory_id":"{t}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "缺 signal → 400");

    // 坏 JSON 语法 → 400
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/feedback", "{not json").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "坏 JSON → 400");
}

// ---- 断言 3：Reader 门——普通用户对他人 personal 记忆反馈 403 ----

#[tokio::test]
async fn collect_reader_gate_denies_normal_user() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 建号链路（users.rs:101 生产形态）：普通用户 bob，无任何 ACL 行
    let bob = create_user_via_api(&app, BOOTSTRAP, "bob", false).await;
    // bootstrap（身份 default）建的记忆落 personal:default——bob 非本人
    // 无显式行 → Role::None < Reader
    let t = make_memory(&app, BOOTSTRAP, None).await;

    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/feedback",
        &format!(r#"{{"memory_id":"{t}","signal":"adopted"}}"#),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "bob 对 personal:default 反馈 → 403（Reader 门）"
    );
    assert!(feedback_events(&lt).await.is_empty(), "拒权路径零事件落库");
}

// ---- 断言 4：无鉴权 router——x-lingtai-actor 头值落 actor 位 ----

#[tokio::test]
async fn no_auth_actor_falls_back_to_header() {
    let dir = DataDir::new();
    // 无鉴权 router（identities=None）：guard.actor() 恒 None → actor 回落
    // x-lingtai-actor 头（缺省 "human:anonymous"）——tests/proposals.rs 同款
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        // M50 AppState 新增字段（[auth.ldap] 未配 = None，现状零漂移）
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let app = build_router(state);

    let t = make_memory(&app, "", None).await;
    // 空 token 的 bearer 头在无鉴权 router 是惰性字符串——绕开 helper 直接
    // 裸头请求，带 x-lingtai-actor
    let resp = req(
        &app,
        "POST",
        "/api/feedback",
        &[
            ("content-type".to_string(), "application/json".to_string()),
            ("x-lingtai-actor".to_string(), "agent-m52".to_string()),
        ],
        &format!(r#"{{"memory_id":"{t}","signal":"adopted"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "无鉴权反馈应 200");
    let ev = feedback_events(&lt).await;
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].actor, "agent-m52", "actor 回落 x-lingtai-actor 头值");

    // 缺省回落：无头 → "human:anonymous"
    let resp = req(
        &app,
        "POST",
        "/api/feedback",
        &[("content-type".to_string(), "application/json".to_string())],
        &format!(r#"{{"memory_id":"{t}","signal":"rejected"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let ev = feedback_events(&lt).await;
    assert_eq!(ev[0].actor, "human:anonymous", "缺省 actor");
}

// ---- 断言 5：多记忆多信号计票 + 净负优先排序 + 三总量 ----

#[tokio::test]
async fn summary_counts_ordering_and_totals() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let a = make_memory(&app, BOOTSTRAP, None).await;
    let b = make_memory(&app, BOOTSTRAP, None).await;
    let c = make_memory(&app, BOOTSTRAP, None).await;

    // A：2 adopted + 1 rejected（净 +1）；B：1 rejected（净 -1 → 排最前）；
    // C：1 adopted（净 -1，与 A 同差——last_signal_at 晚于 A → C 在 A 前）
    fb(&app, &a, "adopted", None).await;
    fb(&app, &a, "rejected", None).await;
    fb(&app, &b, "rejected", None).await;
    fb(&app, &a, "adopted", None).await;
    fb(&app, &c, "adopted", None).await;

    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/feedback/summary", "").await;
    assert_eq!(resp.status(), StatusCode::OK, "summary 应 200");
    let v = json_body(resp).await;
    assert_eq!(v["total"], 5, "三总量：total 全口径");
    assert_eq!(v["adopted"], 3);
    assert_eq!(v["rejected"], 2);
    let mems = v["memories"].as_array().unwrap();
    assert_eq!(mems.len(), 3, "三记忆各一行");
    assert_eq!(mems[0]["memory_id"], b, "净负优先：B（-1）排最前");
    assert_eq!(mems[0]["adopted"], 0);
    assert_eq!(mems[0]["rejected"], 1);
    assert_eq!(
        mems[1]["memory_id"], c,
        "同差 -1：last_signal_at 晚的 C 在 A 前"
    );
    assert_eq!(mems[1]["adopted"], 1);
    assert_eq!(mems[1]["rejected"], 0);
    assert_eq!(mems[2]["memory_id"], a, "A（+1）排最后");
    assert_eq!(mems[2]["adopted"], 2);
    assert_eq!(mems[2]["rejected"], 1);
    assert!(
        mems.iter()
            .all(|m| !m["last_signal_at"].as_str().unwrap().is_empty()),
        "行带 last_signal_at"
    );
    assert!(
        mems.iter().all(|m| m["scope"] == "personal:default"),
        "行带 scope"
    );
}

// ---- 断言 6：since/until 闭区间窗过滤（早于窗的信号不计） ----

#[tokio::test]
async fn summary_time_window() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_memory(&app, BOOTSTRAP, None).await;
    fb(&app, &t, "adopted", None).await;
    // 真实写时钟两次落库 at 必不同（ns 精度 + await 边界）；回读两界
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    fb(&app, &t, "rejected", None).await;
    let ev = feedback_events(&lt).await;
    assert_eq!(ev.len(), 2);
    let (at_rejected, at_adopted) = (ev[0].at.clone(), ev[1].at.clone());
    assert!(
        at_adopted < at_rejected,
        "回读两界严格有序（时钟异常则显式红）"
    );

    let at_adopted_q = urlencode(&at_adopted);
    let at_rejected_q = urlencode(&at_rejected);

    // until = 早信号 at：闭上界恰好含之，晚信号出窗
    let (st, v) = get_summary(&app, &format!("?until={at_adopted_q}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["total"], 1, "until=at1：仅窗内早信号");
    assert_eq!(v["adopted"], 1);
    assert_eq!(v["rejected"], 0);

    // since = 晚信号 at：早于窗的信号不计
    let (st, v) = get_summary(&app, &format!("?since={at_rejected_q}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["total"], 1, "since=at2：早信号不计");
    assert_eq!(v["rejected"], 1);

    // since+until 夹全窗（两界均闭）：两信号都在
    let (st, v) = get_summary(
        &app,
        &format!("?since={at_adopted_q}&until={at_rejected_q}"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["total"], 2, "双闭界夹全窗");

    // 非法 RFC3339（缺时区）→ 400；空串 → 400（空串守卫）
    let (st, _) = get_summary(&app, "?since=2026-11-26T00:00:00").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "缺时区 → 400");
    let (st, v) = get_summary(&app, "?since=").await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "空串 → 400");
    assert!(v.to_string().contains("must not be empty"), "空串守卫文案");
}

/// 超管 GET summary（附查询串原样拼接）。
async fn get_summary(app: &axum::Router, q: &str) -> (StatusCode, serde_json::Value) {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "GET",
        &format!("/api/feedback/summary{q}"),
        "",
    )
    .await;
    (resp.status(), json_body(resp).await)
}

// ---- 断言 7：scope 前缀过滤（team: 记忆不计入） ----

#[tokio::test]
async fn summary_scope_prefix_filter() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let p = make_memory(&app, BOOTSTRAP, None).await;
    let team = make_memory(&app, BOOTSTRAP, Some("team:eng")).await;
    fb(&app, &p, "adopted", None).await;
    fb(&app, &team, "adopted", None).await;

    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!(
            "/api/feedback/summary?scope={}",
            urlencode("personal:default")
        ),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["total"], 1, "前缀过滤：team: 信号不计入总量");
    assert_eq!(v["adopted"], 1);
    let mems = v["memories"].as_array().unwrap();
    assert_eq!(mems.len(), 1, "仅 personal:default 行");
    assert_eq!(mems[0]["memory_id"], p);
    assert_eq!(mems[0]["scope"], "personal:default");
}

// ---- 断言 8：limit 截断（memories 截断，总量仍全口径） ----

#[tokio::test]
async fn summary_limit_truncation() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let a = make_memory(&app, BOOTSTRAP, None).await;
    let b = make_memory(&app, BOOTSTRAP, None).await;
    fb(&app, &a, "adopted", None).await;
    fb(&app, &b, "rejected", None).await;

    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/feedback/summary?limit=1", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        v["memories"].as_array().unwrap().len(),
        1,
        "limit=1 截断 memories"
    );
    assert_eq!(v["total"], 2, "总量仍全口径（不随截断收敛）");
    assert_eq!(v["adopted"], 1);
    assert_eq!(v["rejected"], 1);
}

// ---- 断言 9：可见性过滤——bob 视角不含 personal:other 记忆行 ----

#[tokio::test]
async fn summary_visibility_filter() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let bob = create_user_via_api(&app, BOOTSTRAP, "bob", false).await;
    // bob 本人记忆（无 scope → personal:bob）+ 他人记忆 personal:other
    let mine = make_memory(&app, &bob, None).await;
    let other = make_memory(&app, BOOTSTRAP, Some("personal:other")).await;
    // 两记忆各一条信号（bootstrap 超管可对任意 scope 记反馈）
    fb(&app, &mine, "adopted", None).await;
    fb(&app, &other, "rejected", None).await;

    // bob 视角：personal:bob 行在、personal:other 行不在，总量只见自己的
    let resp = bearer(&app, &bob, "GET", "/api/feedback/summary", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let mems = v["memories"].as_array().unwrap();
    assert_eq!(mems.len(), 1, "bob 视角仅一行");
    assert_eq!(mems[0]["memory_id"], mine, "行 = bob 本人记忆");
    assert_eq!(mems[0]["scope"], "personal:bob");
    assert_eq!(v["total"], 1, "被过滤记忆的信号从总量剔除");
    assert_eq!(v["adopted"], 1);
    assert_eq!(v["rejected"], 0);

    // 对照：超管视角两行全见
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/feedback/summary", "").await;
    let v = json_body(resp).await;
    assert_eq!(v["total"], 2, "超管全可见");
    assert_eq!(v["memories"].as_array().unwrap().len(), 2);
}

// ---- 断言 10：零反馈 → 200 全零 + 空列表 ----

#[tokio::test]
async fn summary_zero_feedback() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 有记忆但零反馈信号
    make_memory(&app, BOOTSTRAP, None).await;
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/feedback/summary", "").await;
    assert_eq!(resp.status(), StatusCode::OK, "零反馈 → 200");
    let v = json_body(resp).await;
    assert_eq!(
        v,
        serde_json::json!({"total": 0, "adopted": 0, "rejected": 0, "memories": []}),
        "零反馈体"
    );
}

// ---- 断言 5：检索曝光记档（spec 2026-12-08-exposure-signals）----

/// /api/search 命中 → memory.exposed 落一条（rank = 序位、query 透传、
/// 无鉴权 actor = "search"）——REST 采集点的行为锁。
#[tokio::test]
async fn search_records_exposure_event() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let app = build_router(state);
    let t = make_memory(&app, "", None).await;
    // REST save 恒落 pending（铁则）——检索默认面只见 active，先翻状态
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{t}/status"),
        &[("content-type".to_string(), "application/json".to_string())],
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "状态面应 200（无鉴权直通）");

    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E7%9B%AE%E6%A0%87%E8%AE%B0%E5%BF%86",
        &[],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "检索应 200");
    let ev = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert_eq!(ev.len(), 1, "一次检索恰一条曝光事件");
    assert_eq!(ev[0].kind, "memory.exposed");
    assert_eq!(ev[0].actor, "search", "无鉴权 actor = 面标记");
    assert_eq!(ev[0].payload["query"], "目标记忆");
    let hits = ev[0].payload["hits"].as_array().unwrap();
    assert!(!hits.is_empty(), "默认治理直通 active，目标应可见");
    assert!(
        hits.iter().any(|h| h["memory_id"] == t),
        "命中集应含目标记忆: {hits:?}"
    );
    assert_eq!(hits[0]["rank"], 1, "首命中序位 1");
}

/// 低置信元信号（spec 2026-12-08-confidence-hint）：thin 判据（返回
/// < 3）→ 响应 retrieval additive 键在场；与曝光事件同请求双断言。
#[tokio::test]
async fn search_thin_hits_carry_retrieval_hint() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let app = build_router(state);
    let t = make_memory(&app, "", None).await;
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{t}/status"),
        &[("content-type".to_string(), "application/json".to_string())],
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // 冷僻查询：零/极少命中 → thin
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E9%9D%9E%E5%B8%B8%E8%A7%81zzzqq",
        &[],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let r = v["retrieval"].as_object().expect("thin → retrieval 键在场");
    assert_eq!(r["hint"], "low");
    assert_eq!(r["reasons"][0], "thin");
    assert_eq!(r["suggestion"], "rephrase-or-graph");
}
