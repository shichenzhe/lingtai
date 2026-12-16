//! M46 Task 3+4 交接单 REST 面集成测试（oneshot 驱动真实 router；tempdir
//! 作 data_dir；身份源 = bootstrap 超管 + users 表，common::authed_test_app
//! 生产形态；建号沿 acl.rs `create_user_via_api` 先例——生产同一条链路）。
//!
//! 覆盖（Task 3）：
//! - POST /api/handoffs：201 + 全量 DTO（id/status=pending/from=请求者）；
//!   body 同名字段 from_user 忽略（capture 的 owner 忽略先例——客户端
//!   不可声明租户）；同工作位 400；缺 to_user / note 缺键 400（store
//!   写入校验 CoreError::Invalid → 400）。
//! - GET /api/handoffs：direction（in/out/all，缺省 all）+ status（逗号
//!   多值，缺省 pending,accepted）过滤；非法值 400；非超管只看己方
//!   （from==me OR to==me）；超管全量（AuthContext.is_super，users 面
//!   先例）；无鉴权信任态全量（management_denied 的 None 放行同源）；
//!   列表瘦身（docs/memory_snapshots 全文不出现——docs_count/
//!   memory_count 计数键替代）。
//! - GET /api/handoffs/{id}：from/to/超管可读；越权 404 与无行同码同
//!   文案（存在性不泄露——transcript_not_found 先例）；详情全量（docs/
//!   memory_snapshots 原文）+ additive 键 `declined`（events 表回查最近
//!   一条 kind='handoff.declined' 且 payload.id==该单——`list_events_by_kind`
//!   限窗扫描，store 无现成按 id 的窄查询，取实现简者）。
//! - R-M46-3-1（F2 收口）：损坏 JSON 行读面 → 400 而非 500（rusqlite
//!   FromSqlConversionFailure 内嵌 CoreError 二次探；row_to_memory
//!   tags/sources 同形态受益，存量行为零变更）。
//!
//! 覆盖（Task 4，动作端点 + 六类审计）：
//! - POST /api/handoffs/{id}/accept：仅 to（from → 403）；重复 accept →
//!   409（状态机冲突，动作面 Invalid 统一判 409 不走 400 通用表）；
//! - done：to|from|超管 三方且当前 accepted（pending 态 → 409）；
//! - cancel：from|超管 任意在手游态；已 cancelled 再 cancel → 204 幂等
//!   （不重复落事件）；
//! - redirect：pending 态 from|超管、accepted 态仅超管（from → 403）；
//!   to_user 变更 + to_machine/to_agent 清空；old_to/new_to 入审计；
//!   目标 username 形态非法 → 400（R-M46-4-1：serve 侧 valid_username
//!   前置校验，store 白名单为防御纵深）；
//! - decline：仅 to 且 pending（单保持 pending）；reason 可缺省/空串，
//!   落详情 declined 键（Task 3 回查 × Task 4 落事件打通）；
//! - 越权 carol 全动作 404（与无行同码同文案，存在性不泄露）；幽灵 id
//!   404；六类 handoff.* 事件 payload 只含标识不含快照内容、actor =
//!   human:<user>；
//! - direction 校验统一（携带项）：超管分支不再静默忽略非法值
//!   （?direction=sideways → 400）。
//!
//! PG 等价（handoff_reachable 脏行防御谓词，R-M46-3-2）在 lingtai-store
//! tests/handoffs.rs 双臂等价套锁定；本文件走 sqlite 生产全链。

mod common;

use common::{DataDir, authed_test_app, create_user_via_api};
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_store::backend::{Role, StoreBackend};
use lingtai_types::model::NewEvent;
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-m46-bootstrap";

/// 四账号夹具：alice/bob/carol（普通）+ root（is_admin 超管）——交接单
/// 三方叙事（发起人/受赠人/局外人）+ 超管旁路。
#[allow(clippy::type_complexity)]
async fn multi_app(dir: &Path) -> (axum::Router, Arc<Lingtai>, String, String, String, String) {
    let (app, lt) = authed_test_app(dir, BOOTSTRAP);
    let alice = create_user_via_api(&app, BOOTSTRAP, "alice", false).await;
    let bob = create_user_via_api(&app, BOOTSTRAP, "bob", false).await;
    let carol = create_user_via_api(&app, BOOTSTRAP, "carol", false).await;
    let root = create_user_via_api(&app, BOOTSTRAP, "root", true).await;
    (app, lt, alice, bob, carol, root)
}

/// 任意 method + 头（owned）+ body 的请求（acl.rs 同款 AsRef 泛型形）。
async fn req<A: AsRef<str>, B: AsRef<str>>(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(A, B)],
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(k.as_ref(), v.as_ref());
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

/// Bearer 鉴权 + JSON body 请求（body 非空补 content-type）。
async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut headers = vec![("authorization", format!("Bearer {token}"))];
    if !body.is_empty() {
        headers.push(("content-type", "application/json".to_string()));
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

/// 建单体（alice 视角的合法形态）：四 JSON 列齐全——docs 带 content、
/// memory_snapshots 带 body、session_refs 带 mac-1/abc 授权对。
/// `extra_from_user` = true 时塞入 body 同名字段 from_user（应被忽略）。
fn handoff_body(to: &str, extra_from_user: bool) -> String {
    let from_user_field = if extra_from_user {
        r#""from_user":"root","#
    } else {
        ""
    };
    format!(
        r##"{{{from_user_field}"to_user":"{to}","from_machine":"mac-1","from_agent":"claude-code","note":{{"state":"ctx","decisions":"d","next_steps":"n","pitfalls":"p"}},"docs":[{{"name":"spec.md","path":"docs/spec.md","content":"# spec content"}}],"memory_snapshots":[{{"id":"01X","type":"semantic","title":"t","body":"memory body"}}],"session_refs":[{{"machine":"mac-1","session_id":"abc"}}]}}"##
    )
}

/// 同工作位建单体：to_user = 请求者本人且 machine 标注相同（agent 均
/// 未声明）——store 校验拒绝（跨用户或同人跨机/跨代理才可交接）。
fn same_desk_body() -> String {
    r#"{"to_user":"alice","from_machine":"mac-1","to_machine":"mac-1","note":{"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"},"docs":[],"memory_snapshots":[],"session_refs":[]}"#.to_string()
}

// ---- POST /api/handoffs + GET /api/handoffs + GET /api/handoffs/{id} 全链 ----

#[tokio::test]
async fn handoff_create_list_detail_flow() {
    let dir = DataDir::new();
    let (app, _lt, alice, bob, carol, root) = multi_app(dir.path()).await;

    // alice 建单 → 201 + 全量 DTO（id/status=pending/from=请求者）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body("bob", false),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建单应 201");
    let v = json_body(resp).await;
    let id = v["id"].as_str().expect("响应应含 id").to_string();
    assert!(!id.is_empty());
    assert_eq!(v["status"], "pending", "初态 pending");
    assert_eq!(v["from_user"], "alice", "from_user 强制 = 请求者");
    assert_eq!(v["to_user"], "bob");
    assert_eq!(
        v["docs"][0]["content"], "# spec content",
        "详情全量含 docs 原文"
    );
    assert_eq!(
        v["memory_snapshots"][0]["body"], "memory body",
        "详情全量含 memory_snapshots 原文"
    );
    assert_eq!(v["session_refs"][0]["machine"], "mac-1");

    // carol（局外人）详情 → 404；与幽灵 id 同码同文案（存在性不泄露——
    // 文案含 id 本身，按 id 归一后逐字比对）
    let resp = bearer(&app, &carol, "GET", &format!("/api/handoffs/{id}"), "").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "越权 404");
    let stranger_404 = body_string(resp).await.replace(&id, "{id}");
    let resp = bearer(&app, &carol, "GET", "/api/handoffs/01NOHANDOFFGHOSTID", "").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        body_string(resp)
            .await
            .replace("01NOHANDOFFGHOSTID", "{id}"),
        stranger_404,
        "越权与无行同文案同码（存在性不泄露）"
    );

    // 同工作位 400（store 写入校验）
    let resp = bearer(&app, &alice, "POST", "/api/handoffs", &same_desk_body()).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "同工作位拒绝");
    // 缺 to_user → 400（身份空 → store Invalid）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        r#"{"note":{"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "缺 to_user 拒绝");
    // note 缺键 → 400（四键齐校验）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        r#"{"to_user":"bob","note":{"state":"s","decisions":"d","next_steps":"n"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "note 缺键拒绝");

    // body 同名字段 from_user 忽略：塞 "from_user":"root" 进不来——
    // 强制 = 请求者 alice（capture 的 owner 忽略先例）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body("bob", true),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let v2 = json_body(resp).await;
    assert_eq!(v2["from_user"], "alice", "body from_user 字段被忽略");

    // bob GET 列表 ?direction=in → 两单都在（收件箱）；?direction=out → 空
    let resp = bearer(&app, &bob, "GET", "/api/handoffs?direction=in", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let inbox = json_body(resp).await;
    let inbox = inbox.as_array().expect("列表响应为数组");
    assert_eq!(inbox.len(), 2, "bob 收件箱 = alice 发来的两单");
    // 列表瘦身：docs/memory_snapshots 全文不出现，计数键替代
    let item = &inbox[0];
    assert!(item.get("docs").is_none(), "列表项不含 docs 全文");
    assert!(
        item.get("memory_snapshots").is_none(),
        "列表项不含 memory_snapshots 全文"
    );
    assert_eq!(item["docs_count"], 1);
    assert_eq!(item["memory_count"], 1);
    let item_s = serde_json::to_string(item).unwrap();
    assert!(
        !item_s.contains("spec content"),
        "docs.content 全文不得出现在列表"
    );
    assert!(
        !item_s.contains("memory body"),
        "memory_snapshots.body 全文不得出现在列表"
    );
    assert_eq!(item["status"], "pending");
    assert_eq!(item["from_user"], "alice");

    let resp = bearer(&app, &bob, "GET", "/api/handoffs?direction=out", "").await;
    let out = json_body(resp).await;
    assert_eq!(out.as_array().unwrap().len(), 0, "bob 发件箱为空");

    // alice GET 列表 ?direction=out → 两单（发件箱）
    let resp = bearer(&app, &alice, "GET", "/api/handoffs?direction=out", "").await;
    let out = json_body(resp).await;
    assert_eq!(out.as_array().unwrap().len(), 2, "alice 发件箱两单");

    // root（is_admin）GET 列表 → 全量（direction 缺省 all；超管旁路方向）
    let resp = bearer(&app, &root, "GET", "/api/handoffs", "").await;
    let all = json_body(resp).await;
    assert_eq!(all.as_array().unwrap().len(), 2, "超管全量");

    // root 详情 → 200（超管旁路 from/to 门槛）
    let resp = bearer(&app, &root, "GET", &format!("/api/handoffs/{id}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "超管可读任意单");

    // bob 详情 → 200 全量：docs/memory_snapshots 原文 + declined null（未拒收）
    let resp = bearer(&app, &bob, "GET", &format!("/api/handoffs/{id}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "受赠人可读");
    let detail = json_body(resp).await;
    assert_eq!(detail["docs"][0]["content"], "# spec content");
    assert_eq!(detail["memory_snapshots"][0]["body"], "memory body");
    assert_eq!(
        detail["declined"],
        serde_json::Value::Null,
        "未拒收 declined=null"
    );
    assert_eq!(detail["accepted_at"], serde_json::Value::Null);

    // status 过滤：缺省 pending,accepted（两单都在）；done 单集 → 空；
    // 多值逗号分隔合法
    let resp = bearer(
        &app,
        &bob,
        "GET",
        "/api/handoffs?direction=in&status=done",
        "",
    )
    .await;
    let done_only = json_body(resp).await;
    assert_eq!(done_only.as_array().unwrap().len(), 0, "无 done 单");
    let resp = bearer(
        &app,
        &bob,
        "GET",
        "/api/handoffs?direction=in&status=pending,done",
        "",
    )
    .await;
    let multi = json_body(resp).await;
    assert_eq!(multi.as_array().unwrap().len(), 2, "逗号多值过滤");

    // 非法 direction / status → 400（store direction 校验 / serve 解析）
    let resp = bearer(&app, &bob, "GET", "/api/handoffs?direction=sideways", "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "direction 非法值");
    let resp = bearer(&app, &bob, "GET", "/api/handoffs?status=bogus", "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "status 非法值");
}

// ---- declined additive 键：events 回查最近一条该单的 handoff.declined ----

#[tokio::test]
async fn handoff_detail_declined_event_latest_match() {
    let dir = DataDir::new();
    let (app, lt, alice, bob, _carol, _root) = multi_app(dir.path()).await;

    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body("bob", false),
    )
    .await;
    let h1 = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body("bob", false),
    )
    .await;
    let h2 = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 事件未落 → 两单 declined 均 null
    let resp = bearer(&app, &bob, "GET", &format!("/api/handoffs/{h1}"), "").await;
    assert_eq!(json_body(resp).await["declined"], serde_json::Value::Null);

    // 注入事件：h1 的拒收（先）→ h2 的拒收（后，更新）→ 干扰事件
    // （kind 不同 / payload.id 不同均不入 h1 的回查）
    for (hid, reason, kind) in [
        (&h1, "schema drift", "handoff.declined"),
        (&h2, "wrong scope", "handoff.declined"),
        (&h1, "noise", "handoff.created"),
        (&h2, "older noise", "handoff.declined_other_id"),
    ] {
        let e = NewEvent {
            kind: kind.to_string(),
            actor: "bob".to_string(),
            payload: serde_json::json!({ "id": hid, "reason": reason }),
        };
        StoreBackend::append_event(&*lt.store, &e).await.unwrap();
    }

    // h1 详情 → declined = 自己那条（reason= schema drift），不是 h2 的
    // 更新事件，也不吃 kind 不同 / payload.id 不同的事件
    let resp = bearer(&app, &bob, "GET", &format!("/api/handoffs/{h1}"), "").await;
    let d1 = json_body(resp).await["declined"].clone();
    assert_eq!(d1["reason"], "schema drift", "回查命中该单自己的拒收事件");
    assert!(
        d1["at"].as_str().map(|s| !s.is_empty()).unwrap_or(false),
        "declined.at 来自事件 at（RFC3339 非空）"
    );
    // h2 详情 → 自己那条（reason= wrong scope）
    let resp = bearer(&app, &bob, "GET", &format!("/api/handoffs/{h2}"), "").await;
    let d2 = json_body(resp).await["declined"].clone();
    assert_eq!(d2["reason"], "wrong scope", "各单回查各自的最近拒收");
}

// ---- R-M46-3-1：损坏 JSON 行读面 400（FromSqlConversionFailure 二次探） ----

#[tokio::test]
async fn handoff_corrupt_json_read_returns_400() {
    let dir = DataDir::new();
    let (app, _lt, alice, _bob, _carol, _root) = multi_app(dir.path()).await;

    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body("bob", false),
    )
    .await;
    let id = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 注入脏行：rusqlite 直改 note 列（store 落盘后二连接 UPDATE——
    // dream_sched.rs:624 先例；DAO 无写坏口，历史脏行/手工改动路径）
    {
        let c = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        c.execute(
            "UPDATE handoffs SET note = '{bad json' WHERE id = ?1",
            rusqlite::params![id],
        )
        .unwrap();
    }

    // alice GET 详情 → 400（损坏 JSON 显式化——修复前 500）
    let resp = bearer(&app, &alice, "GET", &format!("/api/handoffs/{id}"), "").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "损坏 JSON 读面应 400 而非 500（R-M46-3-1 二次探）"
    );
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("bad note json"),
        "错误链含定位（bad note json）：{}",
        v["error"]
    );

    // 列表读面同形受益（list_handoffs 同一 row_to_handoff 转换失败面）
    let resp = bearer(&app, &alice, "GET", "/api/handoffs", "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "列表读面同 400");
}

// ---- 无鉴权信任态：全量读 + from_user=default 建单 ----

#[tokio::test]
async fn handoff_trust_mode_no_auth() {
    let dir = DataDir::new();
    let (app, lt, alice, _bob, _carol, _root) = multi_app(dir.path()).await;

    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body("bob", false),
    )
    .await;
    let id = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 无鉴权 router（同一 state 摘身份中间件——build_router 直通形态）
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend: Arc::new(DirectBackend::with_defaults(Arc::clone(&lt))),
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
    let no_auth = build_router(state);

    // 信任态列表 → 全量（management_denied 的 None 放行同源）
    let resp = req(
        &no_auth,
        "GET",
        "/api/handoffs",
        &[] as &[(&str, String)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list = json_body(resp).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "信任态全量可见");

    // 信任态详情 → 200（超管旁路）
    let resp = req(
        &no_auth,
        "GET",
        &format!("/api/handoffs/{id}"),
        &[] as &[(&str, String)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "信任态详情可读");

    // 信任态建单 → from_user = DEFAULT_OWNER "default"
    let resp = req(
        &no_auth,
        "POST",
        "/api/handoffs",
        &[("content-type", "application/json".to_string())],
        &handoff_body("bob", false),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let v = json_body(resp).await;
    assert_eq!(v["from_user"], "default", "无鉴权态身份恒 DEFAULT_OWNER");
}

// ---- M46 Task 4：动作端点（accept/done/cancel/redirect/decline）+ 审计 ----

/// 建单 helper（夹具）：token 用户建单给 `to`，返回单 id。
async fn create_handoff(app: &axum::Router, token: &str, to: &str) -> String {
    let resp = bearer(
        app,
        token,
        "POST",
        "/api/handoffs",
        &handoff_body(to, false),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "夹具建单应 201");
    json_body(resp).await["id"]
        .as_str()
        .expect("建单响应应含 id")
        .to_string()
}

/// 建单体（显式 to_machine/to_agent 变体）：验证 redirect 清空语义——
/// 初值非空才有"清空"可断言。
fn handoff_body_targeted(to: &str, to_machine: &str, to_agent: &str) -> String {
    format!(
        r#"{{"to_user":"{to}","to_machine":"{to_machine}","to_agent":"{to_agent}","from_machine":"mac-1","from_agent":"claude-code","note":{{"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"}},"docs":[],"memory_snapshots":[],"session_refs":[]}}"#
    )
}

/// 动作端点状态机 × 权限矩阵全链（brief Step 1 用例全量）：
/// accept 仅 to / done 三方且 accepted / redirect 分态分角色 /
/// decline 仅 to 且 pending（单保持 pending）/ cancel 幂等 204 /
/// 越权 carol 全动作 404 / 六类 handoff.* 审计事件 payload 只含标识。
#[tokio::test]
async fn handoff_action_state_machine_and_permissions() {
    let dir = DataDir::new();
    let (app, lt, alice, bob, carol, root) = multi_app(dir.path()).await;

    // ===== accept：仅 to；非法态 409；越权 404 =====
    let h1 = create_handoff(&app, &alice, "bob").await;
    // carol（局外人）全动作 → 404（可见性门外 = 与无行同码，存在性不泄露）
    for action in ["accept", "done", "cancel", "redirect", "decline"] {
        let resp = bearer(
            &app,
            &carol,
            "POST",
            &format!("/api/handoffs/{h1}/{action}"),
            "{}",
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "carol {action} 越权应 404"
        );
    }
    // alice（from）accept → 403（已认证、可见，但不持 accept 角色）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h1}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "from accept 应 403");
    // bob（to）accept → 200 + accepted + accepted_at 落
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h1}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "to accept 应 200");
    let v = json_body(resp).await;
    assert_eq!(v["status"], "accepted", "accept 后状态翻转");
    assert!(
        v["accepted_at"]
            .as_str()
            .map(|s| !s.is_empty())
            .unwrap_or(false),
        "accept 落 accepted_at"
    );
    // 重复 accept → 409（状态机冲突，手动 CONFLICT 不走 400 通用表）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h1}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "重复 accept 应 409");

    // ===== done：to|from|超管 三方且当前 accepted；pending 态 → 409 =====
    let h2 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(&app, &bob, "POST", &format!("/api/handoffs/{h2}/done"), "").await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "pending 态 done 应 409"
    );
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h2}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具 accept");
    // to（bob）done → 200 + done + closed_at 落
    let resp = bearer(&app, &bob, "POST", &format!("/api/handoffs/{h2}/done"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "to done 应 200");
    let v = json_body(resp).await;
    assert_eq!(v["status"], "done");
    assert!(
        v["closed_at"]
            .as_str()
            .map(|s| !s.is_empty())
            .unwrap_or(false),
        "done 落 closed_at"
    );
    // from（alice）/ 超管（root）done → 200（各起一单：bob accept，他人 done）
    for (tok, label) in [(&alice, "from"), (&root, "超管")] {
        let h = create_handoff(&app, &alice, "bob").await;
        let resp = bearer(&app, &bob, "POST", &format!("/api/handoffs/{h}/accept"), "").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = bearer(&app, tok, "POST", &format!("/api/handoffs/{h}/done"), "").await;
        assert_eq!(resp.status(), StatusCode::OK, "{label} done 应 200");
    }

    // ===== redirect：pending 态 from|超管；accepted 态仅超管 =====
    // 初值带 to_machine/to_agent（清空语义要有非空初值可断言）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body_targeted("bob", "mac-9", "codex"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let h3 = json_body(resp).await["id"].as_str().unwrap().to_string();
    // pending 态：alice（from）改派 → 200；to_user 变更 + to_machine/to_agent 清空
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h3}/redirect"),
        r#"{"to_user":"carol"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "pending 态 from redirect 应 200"
    );
    let v = json_body(resp).await;
    assert_eq!(v["to_user"], "carol", "redirect 后 to_user 变更");
    assert_eq!(v["to_machine"], serde_json::Value::Null, "to_machine 清空");
    assert_eq!(v["to_agent"], serde_json::Value::Null, "to_agent 清空");
    assert_eq!(v["status"], "pending", "redirect 不改状态");
    // pending 态：to（bob，原受赠人）redirect → 403（角色 = from|超管）
    let h3b = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h3b}/redirect"),
        r#"{"to_user":"carol"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "pending 态 to redirect 应 403"
    );
    // accepted 态：bob accept 后 alice（from）redirect → 403、root → 200
    let h4 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h4}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h4}/redirect"),
        r#"{"to_user":"carol"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "accepted 态 from redirect 应 403"
    );
    let resp = bearer(
        &app,
        &root,
        "POST",
        &format!("/api/handoffs/{h4}/redirect"),
        r#"{"to_user":"carol"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "accepted 态超管 redirect 应 200"
    );
    assert_eq!(json_body(resp).await["to_user"], "carol");
    // redirect 目标 username 形态非法 → 400（R-M46-4-1 携带项：serve 侧
    // `auth::valid_username` 前置校验，调 store 之前——修正"缺 to_user 键
    // 400 / 键在形态坏 409"的内部不一致，body 输入问题统一 400 通用表；
    // store 侧白名单仍是防御纵深）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h3}/redirect"),
        r#"{"to_user":"BAD"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "redirect 目标形态非法应 400（serve 前置校验）"
    );

    // ===== decline：仅 to 且 pending；单保持 pending；reason 落详情 declined =====
    let h5 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h5}/decline"),
        r#"{"reason":"nope"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "from decline 应 403");
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h5}/decline"),
        r#"{"reason":"需要会话上下文交接"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "to decline 应 200");
    let v = json_body(resp).await;
    assert_eq!(v["status"], "pending", "decline 单保持 pending");
    // 详情 declined 键打通（Task 3 的 events 回查 × Task 4 的落事件）
    let resp = bearer(&app, &bob, "GET", &format!("/api/handoffs/{h5}"), "").await;
    let d = json_body(resp).await["declined"].clone();
    assert_eq!(
        d["reason"], "需要会话上下文交接",
        "decline reason 落详情 declined 键"
    );
    assert!(
        d["at"].as_str().map(|s| !s.is_empty()).unwrap_or(false),
        "declined.at 非空（RFC3339）"
    );
    // accepted 态 decline → 409
    let h6 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h6}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h6}/decline"),
        r#"{"reason":"late"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "accepted 态 decline 应 409"
    );
    // reason 缺键 → 200（可缺省，payload reason=null，详情回查容忍缺键）
    let h7 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h7}/decline"),
        "{}",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "reason 缺键 decline 应 200");
    let resp = bearer(&app, &bob, "GET", &format!("/api/handoffs/{h7}"), "").await;
    let d = json_body(resp).await["declined"].clone();
    assert_eq!(d["reason"], serde_json::Value::Null, "缺 reason → null");

    // ===== cancel：from|超管 任意在手游态；幂等 204 =====
    let h8 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h8}/cancel"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "to cancel 应 403");
    // from（alice）pending 态 cancel → 200
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h8}/cancel"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "from cancel 应 200");
    let v = json_body(resp).await;
    assert_eq!(v["status"], "cancelled");
    assert!(
        v["closed_at"]
            .as_str()
            .map(|s| !s.is_empty())
            .unwrap_or(false),
        "cancel 落 closed_at"
    );
    // 已 cancelled 再 cancel → 204 幂等（空体）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h8}/cancel"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "cancel 幂等应 204");
    // accepted 态 cancel：bob accept 后 alice 撤 → 200
    let h9 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{h9}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{h9}/cancel"),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "accepted 态 from cancel 应 200"
    );
    // 超管 cancel → 200
    let h10 = create_handoff(&app, &alice, "bob").await;
    let resp = bearer(
        &app,
        &root,
        "POST",
        &format!("/api/handoffs/{h10}/cancel"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "超管 cancel 应 200");

    // 幽灵 id → 404（无行与越权同码）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/handoffs/01NOHANDOFFGHOSTID/accept",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "无行 accept 应 404");

    // ===== 六类审计事件核对（list_events_by_kind 新→旧）=====
    // payload 只含标识四键（id/from_user/to_user/to_team），快照内容（note/
    // docs/memory_snapshots）不进事件；actor = human:<user>（R-M9-5）。
    let created = StoreBackend::list_events_by_kind(&*lt.store, "handoff.created", 200)
        .await
        .unwrap();
    let ev = created
        .iter()
        .find(|e| e.payload["id"] == h1)
        .expect("h1 应有 handoff.created 事件");
    assert_eq!(ev.payload["from_user"], "alice");
    assert_eq!(ev.payload["to_user"], "bob");
    assert_eq!(ev.actor, "human:alice", "created actor = 发起人");
    let payload_s = serde_json::to_string(&ev.payload).unwrap();
    assert!(!payload_s.contains("spec content"), "docs 快照不进事件");
    assert!(
        !payload_s.contains("memory body"),
        "memory_snapshots 不进事件"
    );
    assert!(ev.payload.get("note").is_none(), "note 不进事件");

    let accepted = StoreBackend::list_events_by_kind(&*lt.store, "handoff.accepted", 200)
        .await
        .unwrap();
    let ev = accepted
        .iter()
        .find(|e| e.payload["id"] == h1)
        .expect("h1 应有 handoff.accepted 事件");
    assert_eq!(ev.actor, "human:bob", "accepted actor = 受赠人");

    let done = StoreBackend::list_events_by_kind(&*lt.store, "handoff.done", 200)
        .await
        .unwrap();
    assert_eq!(done.len(), 3, "done 事件三条（to/from/超管各一单）");

    let redirected = StoreBackend::list_events_by_kind(&*lt.store, "handoff.redirected", 200)
        .await
        .unwrap();
    let ev = redirected
        .iter()
        .find(|e| e.payload["id"] == h3)
        .expect("h3 应有 handoff.redirected 事件");
    assert_eq!(ev.payload["old_to"], "bob", "redirected 记 old_to");
    assert_eq!(ev.payload["new_to"], "carol", "redirected 记 new_to");
    assert_eq!(ev.actor, "human:alice");

    let cancelled = StoreBackend::list_events_by_kind(&*lt.store, "handoff.cancelled", 200)
        .await
        .unwrap();
    assert_eq!(
        cancelled.len(),
        3,
        "cancelled 事件三条（h8/h9/h10）——幂等 204 不重复落"
    );

    let declined = StoreBackend::list_events_by_kind(&*lt.store, "handoff.declined", 200)
        .await
        .unwrap();
    assert_eq!(
        declined.len(),
        2,
        "declined 事件两条（h5 带 reason / h7 缺键）"
    );
    let ev = declined
        .iter()
        .find(|e| e.payload["id"] == h5)
        .expect("h5 应有 handoff.declined 事件");
    assert_eq!(ev.payload["reason"], "需要会话上下文交接");
    assert_eq!(ev.actor, "human:bob");
}

// ---- direction 校验统一（携带项）：超管分支不再静默忽略非法值 ----

#[tokio::test]
async fn handoff_list_super_direction_validated() {
    let dir = DataDir::new();
    let (app, _lt, _alice, _bob, _carol, root) = multi_app(dir.path()).await;

    // 超管 ?direction=sideways → 400（此前超管走 list_handoffs_all 静默
    // 忽略 direction——收口为非法一律 400）
    let resp = bearer(&app, &root, "GET", "/api/handoffs?direction=sideways", "").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "超管非法 direction 应 400"
    );
    // 合法值照常放行（超管 in/out 不参与过滤仍全量，但不再静默吃掉非法值）
    let resp = bearer(&app, &root, "GET", "/api/handoffs?direction=in", "").await;
    assert_eq!(resp.status(), StatusCode::OK, "超管合法 direction 照常 200");
}

// ---- 团队池单（Task 4）：缺省物化 / gate / 收窄 / 列表 ----

/// 团队成员夹具（store 直造——花名册写面是超管 REST 面，本文件聚焦
/// serve gate 语义，team_project.rs 管理面另有覆盖）。
async fn join_team(lt: &Arc<Lingtai>, team: &str, user: &str) {
    StoreBackend::upsert_team_member(&*lt.store, team, user, Role::Writer)
        .await
        .unwrap();
}

/// 无投递目标建单体（缺省物化形：to_user / to_team 均缺——note 四键齐
/// 的其余合法形态沿 `handoff_body`）。
fn handoff_body_no_target() -> String {
    r#"{"from_machine":"mac-1","from_agent":"claude-code","note":{"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"},"docs":[],"memory_snapshots":[],"session_refs":[]}"#
        .to_string()
}

/// 显式团队池建单体（to_team 形态）。
fn handoff_body_team(team: &str) -> String {
    format!(
        r#"{{"to_team":"{team}","from_machine":"mac-1","from_agent":"claude-code","note":{{"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"}},"docs":[],"memory_snapshots":[],"session_refs":[]}}"#
    )
}

/// 建池单夹具（token 用户缺省物化形建单，返回单 id）。
async fn create_pool(app: &axum::Router, token: &str) -> String {
    let resp = bearer(
        app,
        token,
        "POST",
        "/api/handoffs",
        &handoff_body_no_target(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "夹具建池单应 201");
    json_body(resp).await["id"]
        .as_str()
        .expect("建单响应应含 id")
        .to_string()
}

/// 缺省物化四态：零团队 400（文案指路建团队）/ 恰一团队物化 to_team
/// （to_user null）/ 多团队 400（须显式选）；显式 to_team 不受创建者成员
/// 资格约束，但悬空（未注册团队）400；to_user 与 to_team 同传 400。
#[tokio::test]
async fn pool_creation_defaults() {
    let dir = DataDir::new();
    let (app, lt, alice, bob, _carol, _root) = multi_app(dir.path()).await;

    // 零团队 → 400（文案指路「先建团队」）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body_no_target(),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "零团队缺省建单应 400"
    );
    assert!(
        json_body(resp).await["error"]
            .as_str()
            .is_some_and(|s| s.contains("团队")),
        "零团队文案指路建团队"
    );

    // 恰一团队 → 201 且物化 to_team（to_user null）
    join_team(&lt, "team:x", "alice").await;
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body_no_target(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "唯一团队缺省物化应 201");
    let v = json_body(resp).await;
    assert_eq!(v["to_team"], "team:x", "缺省物化 to_team = 唯一团队");
    assert_eq!(v["to_user"], serde_json::Value::Null, "池单 to_user null");
    assert_eq!(v["status"], "pending");

    // 多团队 → 400（文案指路显式选）
    join_team(&lt, "team:y", "alice").await;
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body_no_target(),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "多团队缺省建单应 400"
    );
    assert!(
        json_body(resp).await["error"]
            .as_str()
            .is_some_and(|s| s.contains("显式选")),
        "多团队文案指路显式选 to_team"
    );

    // to_user 与 to_team 同传 → 400（一单一个投递目标）
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        r#"{"to_user":"bob","to_team":"team:x","from_machine":"mac-1","note":{"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"},"docs":[],"memory_snapshots":[],"session_refs":[]}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "to_user 与 to_team 同传应 400"
    );

    // to_team 悬空（未注册团队）→ 400
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/handoffs",
        &handoff_body_team("team:ghost"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "悬空 to_team 应 400"
    );
    assert!(
        json_body(resp).await["error"]
            .as_str()
            .is_some_and(|s| s.contains("team:ghost")),
        "悬空文案点名团队"
    );

    // 对照：显式指定在册团队 → 201（不受创建者成员资格约束——bob 不在
    // team:y 也能显式投给该队）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/handoffs",
        &handoff_body_team("team:y"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "显式在册团队应 201");
    let v = json_body(resp).await;
    assert_eq!(v["to_team"], "team:y");
    assert_eq!(v["to_user"], serde_json::Value::Null);
}

/// 池单 gate：成员可见 / 无团队 404；成员认领 200（to_user 物化 bob +
/// to_team 保留）/ 重复认领 409 / 认领后其他成员 accept 403；done 第二道
/// 角色门（接手人 / from 200，其他成员 403）；超管 accept 403
/// （recipient-only 不豁免）；池单 decline 恒 403。
#[tokio::test]
async fn pool_gates_claim_done_decline() {
    let dir = DataDir::new();
    let (app, lt, alice, bob, carol, root) = multi_app(dir.path()).await;
    let erin = create_user_via_api(&app, BOOTSTRAP, "erin", false).await;
    for u in ["alice", "bob", "carol"] {
        join_team(&lt, "team:x", u).await;
    }

    let pool = create_pool(&app, &alice).await;

    // 成员可见（bob / carol）；无团队（erin）404
    for tok in [&bob, &carol] {
        let resp = bearer(&app, tok, "GET", &format!("/api/handoffs/{pool}"), "").await;
        assert_eq!(resp.status(), StatusCode::OK, "团队成员可见池单");
    }
    let resp = bearer(&app, &erin, "GET", &format!("/api/handoffs/{pool}"), "").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "无团队不可见池单");

    // bob 认领 → 200：to_user 物化 bob + accepted + accepted_at + to_team 保留
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "成员认领应 200");
    let v = json_body(resp).await;
    assert_eq!(v["to_user"], "bob", "认领物化 to_user = 认领人");
    assert_eq!(v["status"], "accepted");
    assert_eq!(v["to_team"], "team:x", "认领后 to_team 保留（出身标记）");
    assert!(
        v["accepted_at"].as_str().is_some_and(|s| !s.is_empty()),
        "认领封 accepted_at"
    );

    // bob（认领人）再 accept → 409（幂等口径与定向单重复 accept 一致）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "重复认领应 409");

    // 认领后其他成员（carol）accept → 403（recipient-only，to_user 已物化）
    let resp = bearer(
        &app,
        &carol,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "认领后他人 accept 403"
    );
    // 认领后团队持续可见（accepted 仍见——变的只是所有权）
    let resp = bearer(&app, &carol, "GET", &format!("/api/handoffs/{pool}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "认领后团队成员仍可见");

    // done：接手人（bob）→ 200
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{pool}/done"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "接手人 done 应 200");
    assert_eq!(json_body(resp).await["status"], "done");

    // done 第二道门：from（alice）200 / 其他成员（carol）403
    let p2 = create_pool(&app, &alice).await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{p2}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具认领");
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{p2}/done"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "from done 应 200");

    let p3 = create_pool(&app, &alice).await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{p3}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具认领");
    let resp = bearer(
        &app,
        &carol,
        "POST",
        &format!("/api/handoffs/{p3}/done"),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "团队成员可见但不可 done（第二道角色门）"
    );

    // 超管 accept → 403（recipient-only：is_super 不豁免，沿定向单口径；
    // root 零团队——成员资格来自花名册，与超管位无关）
    let p4 = create_pool(&app, &alice).await;
    let resp = bearer(
        &app,
        &root,
        "POST",
        &format!("/api/handoffs/{p4}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "超管认领他人池单 403");

    // Important-1：超管恰是目标团队花名册成员 → 认领未认领池单 200
    // （spec §3.3 角色门公式对超管同样成立——成员资格来自花名册；超管
    // 短路留下的空 my_teams 不得吃掉这一支）。显式投 team:y（root 在
    // team:y，alice 不在也能显式建）
    join_team(&lt, "team:y", "root").await;
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body_team("team:y"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let p6 = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        &root,
        "POST",
        &format!("/api/handoffs/{p6}/accept"),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "目标团队成员超管认领池单应 200（spec 公式对超管成立）"
    );
    let v = json_body(resp).await;
    assert_eq!(v["to_user"], "root", "认领物化 to_user = 超管本人");
    assert_eq!(v["to_team"], "team:y", "认领后 to_team 保留");

    // decline：池单（认领前）成员 → 403（角色门 to only，池单恒空不中）
    let p5 = create_pool(&app, &alice).await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{p5}/decline"),
        r#"{"reason":"pool"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "池单 decline 恒 403");
}

/// 池单收窄：done / cancelled 后非相关方成员 404（可见性收窄回
/// from/to/超管）；from 与接手人仍可见。
#[tokio::test]
async fn pool_visibility_narrows_after_close() {
    let dir = DataDir::new();
    let (app, lt, alice, bob, carol, _root) = multi_app(dir.path()).await;
    for u in ["alice", "bob", "carol"] {
        join_team(&lt, "team:x", u).await;
    }

    // done 收窄
    let p1 = create_pool(&app, &alice).await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{p1}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具认领");
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{p1}/done"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具 done");
    let resp = bearer(&app, &carol, "GET", &format!("/api/handoffs/{p1}"), "").await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "done 后非接手成员收窄 404"
    );
    // 相关方（接手人 bob / from alice）仍可见
    let resp = bearer(&app, &bob, "GET", &format!("/api/handoffs/{p1}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "接手人 done 后仍可见");
    let resp = bearer(&app, &alice, "GET", &format!("/api/handoffs/{p1}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "from done 后仍可见");

    // cancelled 收窄（from 撤回同收）
    let p2 = create_pool(&app, &alice).await;
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{p2}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具认领");
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{p2}/cancel"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具 cancel");
    let resp = bearer(&app, &carol, "GET", &format!("/api/handoffs/{p2}"), "").await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "cancelled 后非接手成员收窄 404"
    );
}

/// I-1（终审修复波）：池单并发认领的落败方不得拿到可被 rest 网关折成
/// `already:true` 假成功的 409——网关幂等面只折「409 + 现态 accepted」，
/// 403 透传为错误。真实竞窗（B 过角色门后、claim 前单被 A 认领）在顺序
/// 测试里不可达，本用例走等价路径：**预先 accept + B 再调 accept**——
/// B 的请求在角色门读到已物化的 to_user 落 403，与竞窗落败方经
/// Invalid 后回读现态落 403 同码同文案（对网关的可观语义一致）；另锁
/// 认领人本人重复 accept 仍 409（幂等折判兼容零改动）与「受赠人被改派
/// 后再 accept」的定向单同向断言（404——可见性门先拒，同样非 409）。
/// m-4：非成员 accept 池单 → 404（可见性门先拒）；超管 GET 未认领池单
/// → 200。
#[tokio::test]
async fn pool_claim_loser_403_not_foldable_409() {
    let dir = DataDir::new();
    let (app, lt, alice, bob, carol, root) = multi_app(dir.path()).await;
    let erin = create_user_via_api(&app, BOOTSTRAP, "erin", false).await;
    for u in ["alice", "bob", "carol"] {
        join_team(&lt, "team:x", u).await;
    }

    // m-4：非成员（erin）accept 未认领池单 → 404（可见性门先拒，
    // 存在性不泄露）；超管 GET 未认领池单 → 200（可见性门对超管开放）
    let pool = create_pool(&app, &alice).await;
    let resp = bearer(
        &app,
        &erin,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "非成员 accept 应 404");
    let resp = bearer(&app, &root, "GET", &format!("/api/handoffs/{pool}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "超管读未认领池单应 200");

    // I-1 等价路径：bob 先认领（竞窗里的胜方），carol（同队成员 = 竞窗
    // 里的落败方）再 accept → 403——不是 409，rest 网关不会折成假成功
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具认领");
    let resp = bearer(
        &app,
        &carol,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "认领落败方（等价路径）应 403 而非可折成 already:true 的 409"
    );

    // 幂等兼容：认领人本人重复 accept → 409（回读现态 to_user == 本人，
    // 维持 409——rest 网关折 already:true 的既有口径不动）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "认领人重复 accept 应 409"
    );

    // 定向单同向：受赠人被改派后再 accept——顺序路径下原受赠人已失去
    // 可见性（可见性门 from/to/超管，to 已是新人）→ 404；竞窗内（读过旧
    // to_user 过门、claim Invalid 后回读现态）落 403——两条路都不是 409，
    // rest 网关均不会折成 already:true
    let resp = bearer(
        &app,
        &alice,
        "POST",
        "/api/handoffs",
        &handoff_body(&carol, false),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "夹具定向单");
    let directed = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        &alice,
        "POST",
        &format!("/api/handoffs/{directed}/redirect"),
        r#"{"to_user":"carol"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具改派 bob → carol");
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{directed}/accept"),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "被改派后的原受赠人 accept 顺序路径应 404（不可见），非 409"
    );
}

/// 池单列表：in 含本队活跃池单（列表瘦身 DTO 带 to_team 键）/ out 不含 /
/// 零团队用户不见任何池单 / 认领后（accepted）仍含 / done 后收窄不含。
#[tokio::test]
async fn pool_list_in_out_and_narrowing() {
    let dir = DataDir::new();
    let (app, lt, alice, bob, _carol, _root) = multi_app(dir.path()).await;
    let erin = create_user_via_api(&app, BOOTSTRAP, "erin", false).await;
    for u in ["alice", "bob"] {
        join_team(&lt, "team:x", u).await;
    }

    let pool = create_pool(&app, &alice).await;

    // bob 收件箱含池单（列表项带 to_team 键）
    let resp = bearer(&app, &bob, "GET", "/api/handoffs?direction=in", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let inbox = json_body(resp).await;
    let inbox = inbox.as_array().expect("列表为数组");
    assert_eq!(inbox.len(), 1, "收件箱含本队池单");
    assert_eq!(inbox[0]["id"], serde_json::json!(pool));
    assert_eq!(inbox[0]["to_team"], "team:x", "列表项带 to_team");
    assert_eq!(inbox[0]["to_user"], serde_json::Value::Null);

    // out 不含池单支（alice 发件箱含——方向维度）
    let resp = bearer(&app, &bob, "GET", "/api/handoffs?direction=out", "").await;
    let out = json_body(resp).await;
    assert_eq!(out.as_array().unwrap().len(), 0, "bob out 不含池单");
    let resp = bearer(&app, &alice, "GET", "/api/handoffs?direction=out", "").await;
    let out = json_body(resp).await;
    assert_eq!(out.as_array().unwrap().len(), 1, "alice out 含（from 向）");

    // 零团队用户（erin）不见任何池单
    let resp = bearer(&app, &erin, "GET", "/api/handoffs?direction=in", "").await;
    let got = json_body(resp).await;
    assert_eq!(
        got.as_array().unwrap().len(),
        0,
        "零团队用户不见池单（缺省 statuses 含 pending 也不进）"
    );

    // 认领后（accepted）团队仍见
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{pool}/accept"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具认领");
    let resp = bearer(&app, &bob, "GET", "/api/handoffs?direction=in", "").await;
    let got = json_body(resp).await;
    assert_eq!(got.as_array().unwrap().len(), 1, "认领后收件箱仍含");

    // done 后收窄不含
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/handoffs/{pool}/done"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具 done");
    let resp = bearer(&app, &bob, "GET", "/api/handoffs?direction=in", "").await;
    let got = json_body(resp).await;
    assert_eq!(got.as_array().unwrap().len(), 0, "done 后池单从收件箱收窄");
}
