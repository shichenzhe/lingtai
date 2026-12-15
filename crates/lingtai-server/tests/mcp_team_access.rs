//! MCP 直连面的团队权限集成测试：oneshot 驱动真实 router（多用户模式、
//! sqlite 临时库），普通用户经 `/mcp` 按 ACL / 成员 / 档位读写团队库，
//! 与 REST `/api/search` 同判法；超管、单 token 与无鉴权部署的行为不变。

mod common;

use common::{DataDir, create_user_via_api};

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{
    AppState, build_router, build_router_with_auth, build_router_with_identities,
};
use lingtai_store::backend::{Role, Visibility};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript};
use lingtai_types::pointer::content_hash16;
use tower::ServiceExt;

/// bootstrap 超管 token（建号与播种用）。
const BOOTSTRAP: &str = "tok-team-access";
/// 播种检索共用关键字（ASCII 词嵌中文正文，jieba 分词）。
const KW: &str = "teamaccess";

struct Fixture {
    app: axum::Router,
    lt: Arc<Lingtai>,
    _dir: DataDir,
}

/// 起服态：`team:eng` 上三条 ACL 行（rita=reader / wanda=writer /
/// omar=admin）；`team:sec` 设 private 档位，beck 是它的 reader 成员。
async fn seeded_state(lt: &Arc<Lingtai>) -> AppState {
    lt.store
        .set_acl("team:eng", "rita", Role::Reader)
        .await
        .unwrap();
    lt.store
        .set_acl("team:eng", "wanda", Role::Writer)
        .await
        .unwrap();
    lt.store
        .set_acl("team:eng", "omar", Role::Admin)
        .await
        .unwrap();
    lt.store
        .upsert_scope_meta("team:sec", Visibility::Private, None, None)
        .await
        .unwrap();
    lt.store
        .upsert_team_member("team:sec", "beck", Role::Reader)
        .await
        .unwrap();
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(lt),
        "personal:default",
        "default",
        None,
    ));
    AppState {
        system_config: Default::default(),
        lt: Arc::clone(lt),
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
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

/// 多用户起服 + 四个普通账号（依次 rita / wanda / omar / xu）。
async fn multi() -> (Fixture, [String; 4]) {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let state = seeded_state(&lt).await;
    let app = build_router_with_identities(
        state,
        Some(AuthIdentities::db_backed(
            Some(BOOTSTRAP.into()),
            Arc::clone(&lt),
        )),
    );
    let [rita, wanda, omar, xu] = [
        create_user_via_api(&app, BOOTSTRAP, "rita", false).await,
        create_user_via_api(&app, BOOTSTRAP, "wanda", false).await,
        create_user_via_api(&app, BOOTSTRAP, "omar", false).await,
        create_user_via_api(&app, BOOTSTRAP, "xu", false).await,
    ];
    (Fixture { app, lt, _dir: dir }, [rita, wanda, omar, xu])
}

/// 单 token（恒超管）与无鉴权两种部署形态，同一套种子。
async fn plain_app(single_token: bool) -> Fixture {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let state = seeded_state(&lt).await;
    let app = if single_token {
        build_router_with_auth(state, Some(BOOTSTRAP.into()))
    } else {
        build_router(state)
    };
    Fixture { app, lt, _dir: dir }
}

/// 直落一条 active 行，返回 id。
async fn seed(lt: &Lingtai, scope: &str, body: &str, type_: MemoryType) -> String {
    lt.add(NewMemory {
        type_,
        scope: scope.into(),
        title: None,
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    })
    .await
    .unwrap()
    .id
}

/// 直落一条已触发的提醒行，返回 id。
async fn seed_due_fired(lt: &Lingtai, scope: &str) -> String {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: None,
            body: "团队库的到期事项正文".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: Some("2020-01-01T00:00:00Z".into()),
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    lt.store
        .fire_due_triggers(
            std::slice::from_ref(&m.id),
            &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        )
        .await
        .unwrap();
    m.id
}

/// 底账记忆行数（「被拒的写入不落行」的观察量）。
async fn row_count(lt: &Lingtai) -> usize {
    lt.store
        .list_memories(None, None, None, None, None, 1000, 0)
        .await
        .unwrap()
        .len()
}

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    auth: Option<&str>,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn text(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).expect("响应体应为 UTF-8")
}

/// 无会话（2026-07-28 代际）的 `/mcp` 请求 → JSON-RPC 消息（SSE 体与
/// 直接 JSON 体都收，取首个含 result 或 error 的）。
async fn mcp_rpc(
    app: &axum::Router,
    auth: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let mut params = params;
    let mut meta = params
        .get("_meta")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    meta["io.modelcontextprotocol/protocolVersion"] = serde_json::json!("2026-07-28");
    meta["io.modelcontextprotocol/clientCapabilities"] = serde_json::json!({ "tools": {} });
    params["_meta"] = meta;
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method);
    if let Some(name) = params.get("name").and_then(|n| n.as_str()) {
        b = b.header("mcp-name", name);
    } else if let Some(uri) = params.get("uri").and_then(|n| n.as_str()) {
        b = b.header("mcp-name", uri);
    }
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": params
    });
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let text = text(resp).await;
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
        return v;
    }
    text.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("data 行应为合法 JSON"))
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .unwrap_or_else(|| panic!("响应应含 JSON-RPC 消息：{text}"))
}

async fn tool_as(
    app: &axum::Router,
    auth: Option<&str>,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    mcp_rpc(
        app,
        auth,
        "tools/call",
        serde_json::json!({ "name": name, "arguments": arguments }),
    )
    .await
}

async fn tool(
    app: &axum::Router,
    auth: &str,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    tool_as(app, Some(auth), name, arguments).await
}

/// tools/call 被拒：invalid_params，返回错误文案。
fn refused(msg: &serde_json::Value) -> String {
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32602),
        "须 invalid_params：{msg}"
    );
    msg["error"]["message"]
        .as_str()
        .expect("error 应有 message")
        .to_string()
}

/// tools/call 成功结果的工具产物。
fn payload(msg: &serde_json::Value) -> serde_json::Value {
    assert!(msg.get("error").is_none(), "调用应成功：{msg}");
    let result = &msg["result"];
    if let Some(sc) = result.get("structuredContent") {
        return sc.clone();
    }
    let text = result["content"][0]["text"]
        .as_str()
        .expect("应有 text content");
    serde_json::from_str(text).expect("text content 应为工具产物 JSON")
}

/// 检索结果的命中 id 集合（升序，便于比较）。
fn hit_ids(payload: &serde_json::Value) -> Vec<String> {
    let mut ids: Vec<String> = payload["hits"]
        .as_array()
        .expect("应有 hits")
        .iter()
        .map(|h| h["id"].as_str().expect("命中应有 id").to_string())
        .collect();
    ids.sort();
    ids
}

fn sorted<const N: usize>(ids: [&str; N]) -> Vec<String> {
    let mut v: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// 直连 `memory_search`（查询恒为 KW）的命中 id 集合；被拒时返回文案。
async fn mcp_search_ids(
    app: &axum::Router,
    auth: &str,
    scope: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args = serde_json::json!({ "query": KW });
    if let Some(s) = scope {
        args["scope"] = serde_json::json!(s);
    }
    let msg = tool(app, auth, "memory_search", args).await;
    if msg.get("error").is_some() {
        return Err(refused(&msg));
    }
    Ok(hit_ids(&payload(&msg)))
}

/// REST `/api/search`（查询恒为 KW）的命中 id 集合；非 200 时返回状态码。
async fn rest_search_ids(
    app: &axum::Router,
    auth: &str,
    scope: Option<&str>,
) -> Result<Vec<String>, StatusCode> {
    let mut uri = format!("/api/search?q={KW}");
    if let Some(s) = scope {
        uri.push_str("&scope=");
        uri.push_str(s);
    }
    let resp = req(app, "GET", &uri, Some(auth)).await;
    if resp.status() != StatusCode::OK {
        return Err(resp.status());
    }
    let v: serde_json::Value = serde_json::from_str(&text(resp).await).unwrap();
    Ok(hit_ids(&v))
}

/// 两面一致：同身份同请求，命中 id 集合相同；REST 403 的地方工具层必须
/// 也是拒绝。
async fn assert_same_as_rest(app: &axum::Router, auth: &str, scope: Option<&str>, ctx: &str) {
    match (
        rest_search_ids(app, auth, scope).await,
        mcp_search_ids(app, auth, scope).await,
    ) {
        (Ok(rest), Ok(mcp)) => assert_eq!(mcp, rest, "{ctx}：两面命中应相同"),
        (Err(status), Err(_)) => {
            assert_eq!(status, StatusCode::FORBIDDEN, "{ctx}：REST 侧应是 403")
        }
        (rest, mcp) => panic!("{ctx}：两面判定不一致——REST {rest:?}，工具层 {mcp:?}"),
    }
}

/// skills/list 供给的 skill 名（`lingtai-<id>`）集合，升序。
async fn skill_names(app: &axum::Router, auth: Option<&str>) -> Vec<String> {
    let msg = mcp_rpc(app, auth, "skills/list", serde_json::json!({})).await;
    assert!(msg.get("error").is_none(), "skills/list 应成功：{msg}");
    let mut names: Vec<String> = msg["result"]["skills"]
        .as_array()
        .expect("skills 数组")
        .iter()
        .map(|s| {
            s["frontmatter"]["name"]
                .as_str()
                .expect("skill 应有 name")
                .to_string()
        })
        .collect();
    names.sort();
    names
}

/// 两面一致：四个身份 × 缺省检索与四种 scope，直连 `memory_search` 与
/// 同身份的 REST `/api/search` 同答案。
#[tokio::test]
async fn search_matches_rest_for_every_grant() {
    let (fx, [rita, wanda, omar, xu]) = multi().await;
    let eng_a = seed(
        &fx.lt,
        "team:eng",
        &format!("{KW} 团队库样本甲"),
        MemoryType::Semantic,
    )
    .await;
    let eng_b = seed(
        &fx.lt,
        "team:eng",
        &format!("{KW} 团队库样本乙"),
        MemoryType::Semantic,
    )
    .await;
    let rita_own = seed(
        &fx.lt,
        "personal:rita",
        &format!("{KW} rita 本人样本"),
        MemoryType::Semantic,
    )
    .await;
    seed(
        &fx.lt,
        "team:sec",
        &format!("{KW} 私有团队样本"),
        MemoryType::Semantic,
    )
    .await;
    for (name, token) in [
        ("rita", &rita),
        ("wanda", &wanda),
        ("omar", &omar),
        ("xu", &xu),
    ] {
        let auth = bearer(token);
        assert_same_as_rest(&fx.app, &auth, None, &format!("{name} 缺省检索")).await;
        for scope in ["team:eng", "team:eng*", "team:sec", "personal:rita"] {
            assert_same_as_rest(
                &fx.app,
                &auth,
                Some(scope),
                &format!("{name} scope={scope}"),
            )
            .await;
        }
    }
    // 逐项点明（上面的集合比较可能两边都是空集）
    assert_eq!(
        mcp_search_ids(&fx.app, &bearer(&rita), None).await.unwrap(),
        sorted([&eng_a, &eng_b, &rita_own]),
        "reader 缺省检索 = 团队库两条 + 本人一条"
    );
    assert_eq!(
        mcp_search_ids(&fx.app, &bearer(&xu), Some("team:eng"))
            .await
            .unwrap(),
        sorted([&eng_a, &eng_b]),
        "没有任何授权的用户读得到内部档位的团队库"
    );
    assert!(
        mcp_search_ids(&fx.app, &bearer(&xu), Some("personal:rita"))
            .await
            .unwrap_err()
            .contains("身份无权"),
        "他人个人库：工具层拒绝"
    );
    assert_eq!(
        rest_search_ids(&fx.app, &bearer(&xu), Some("personal:rita"))
            .await
            .unwrap_err(),
        StatusCode::FORBIDDEN,
        "他人个人库：REST 403"
    );
}

/// 角色矩阵：reader 与没有任何授权的用户写入口全拒、底账无新行；writer
/// 能新增与提案；admin 能确认提醒。
#[tokio::test]
async fn acl_rows_decide_what_team_members_can_do() {
    let (fx, [rita, wanda, omar, xu]) = multi().await;
    let eng = seed(
        &fx.lt,
        "team:eng",
        &format!("{KW} 团队库样本"),
        MemoryType::Semantic,
    )
    .await;
    let before = row_count(&fx.lt).await;

    for token in [&rita, &xu] {
        let auth = bearer(token);
        for (name, args, needed) in [
            (
                "memory_add",
                serde_json::json!({
                    "type": "semantic", "scope": "team:eng",
                    "body": format!("{KW} 被拒的写入样本正文")
                }),
                "writer",
            ),
            (
                "memory_edit",
                serde_json::json!({ "id": eng, "body": format!("{KW} 被拒的修正正文") }),
                "writer",
            ),
            (
                "memory_deprecate",
                serde_json::json!({ "id": eng, "reason": format!("{KW} 被拒的废弃理由") }),
                "writer",
            ),
            ("reminder_ack", serde_json::json!({ "id": eng }), "admin"),
        ] {
            let msg = refused(&tool(&fx.app, &auth, name, args).await);
            assert!(
                msg.contains("身份无权") && msg.contains(needed),
                "{name}：{msg}"
            );
        }
    }
    assert_eq!(row_count(&fx.lt).await, before, "被拒的写入不落任何行");

    // 读得到
    let got = payload(
        &tool(
            &fx.app,
            &bearer(&rita),
            "memory_get",
            serde_json::json!({ "id": eng }),
        )
        .await,
    );
    assert_eq!(got["scope"], serde_json::json!("team:eng"));

    // writer：新增与提案都落 pending，目标行不被改动，确认提醒仍拒
    let wanda = bearer(&wanda);
    let added = payload(
        &tool(
            &fx.app,
            &wanda,
            "memory_add",
            serde_json::json!({
                "type": "semantic", "scope": "team:eng", "body": "写手写入的一条样本正文"
            }),
        )
        .await,
    );
    assert_eq!(added["scope"], serde_json::json!("team:eng"));
    assert_eq!(added["status"], serde_json::json!("pending"));
    let proposal = payload(
        &tool(
            &fx.app,
            &wanda,
            "memory_edit",
            serde_json::json!({ "id": eng, "body": format!("{KW} 写手提出的修正正文") }),
        )
        .await,
    );
    assert_eq!(proposal["status"], serde_json::json!("pending"));
    assert_eq!(
        proposal["sources"],
        serde_json::json!([format!("lt:edit:{eng}")])
    );
    assert_eq!(
        fx.lt.get(&eng).await.unwrap().unwrap().body,
        format!("{KW} 团队库样本"),
        "目标行正文不被提案改动"
    );
    assert!(
        refused(
            &tool(
                &fx.app,
                &wanda,
                "reminder_ack",
                serde_json::json!({ "id": eng })
            )
            .await
        )
        .contains("admin"),
        "writer 确认提醒须拒"
    );

    // admin：确认提醒成功
    let fired = seed_due_fired(&fx.lt, "team:eng").await;
    let acked = payload(
        &tool(
            &fx.app,
            &bearer(&omar),
            "reminder_ack",
            serde_json::json!({ "id": fired }),
        )
        .await,
    );
    assert_eq!(acked["acked"], serde_json::json!(1));
}

/// private 档位的团队库：非成员不可见；成员读得到、按成员角色写。
#[tokio::test]
async fn private_team_is_closed_to_non_members() {
    let (fx, [_rita, _wanda, _omar, xu]) = multi().await;
    let sec = seed(
        &fx.lt,
        "team:sec",
        &format!("{KW} 私有团队样本"),
        MemoryType::Semantic,
    )
    .await;
    let xu = bearer(&xu);
    assert!(
        mcp_search_ids(&fx.app, &xu, None).await.unwrap().is_empty(),
        "非成员的缺省检索看不到 private 团队"
    );
    let msg = refused(
        &tool(
            &fx.app,
            &xu,
            "memory_search",
            serde_json::json!({ "query": KW, "scope": "team:sec" }),
        )
        .await,
    );
    assert!(msg.contains("身份无权") && msg.contains("reader"), "{msg}");
    assert!(
        refused(&tool(&fx.app, &xu, "memory_get", serde_json::json!({ "id": sec })).await)
            .contains("reader"),
        "非成员读 private 团队的行须拒"
    );

    let beck = bearer(&create_user_via_api(&fx.app, BOOTSTRAP, "beck", false).await);
    assert_eq!(
        mcp_search_ids(&fx.app, &beck, Some("team:sec"))
            .await
            .unwrap(),
        vec![sec.clone()],
        "成员读得到 private 团队"
    );
    let msg = refused(
        &tool(
            &fx.app,
            &beck,
            "memory_add",
            serde_json::json!({ "type": "semantic", "scope": "team:sec", "body": "成员写不进的样本正文" }),
        )
        .await,
    );
    assert!(msg.contains("writer"), "{msg}");
}

/// 技能供给面跟随可见性：内部档位的团队库人人可见，他人个人库与
/// private 团队只在各自的授权范围内可见。
#[tokio::test]
async fn skills_supply_follows_visibility() {
    let (fx, [_rita, _wanda, _omar, xu]) = multi().await;
    let eng = seed(
        &fx.lt,
        "team:eng",
        "团队库的一条技能正文",
        MemoryType::Procedural,
    )
    .await;
    let rita_skill = seed(
        &fx.lt,
        "personal:rita",
        "他人个人库的技能正文",
        MemoryType::Procedural,
    )
    .await;
    let sec = seed(
        &fx.lt,
        "team:sec",
        "私有团队库的技能正文",
        MemoryType::Procedural,
    )
    .await;
    let name = |id: &str| format!("lingtai-{id}");
    assert_eq!(
        skill_names(&fx.app, Some(&bearer(&xu))).await,
        [name(&eng)],
        "没有任何授权的用户只见到内部档位团队库的技能"
    );
    let beck = bearer(&create_user_via_api(&fx.app, BOOTSTRAP, "beck", false).await);
    assert_eq!(
        skill_names(&fx.app, Some(&beck)).await,
        sorted([&eng, &sec])
            .iter()
            .map(|s| name(s))
            .collect::<Vec<_>>(),
        "成员见到自己团队的技能"
    );
    assert_eq!(
        skill_names(&fx.app, Some(&bearer(BOOTSTRAP))).await,
        sorted([&eng, &rita_skill, &sec])
            .iter()
            .map(|s| name(s))
            .collect::<Vec<_>>(),
        "超管见全域"
    );
    let msg = mcp_rpc(
        &fx.app,
        Some(&bearer(&xu)),
        "skills/get",
        serde_json::json!({ "uri": format!("skill://{}/SKILL.md", name(&rita_skill)) }),
    )
    .await;
    assert_eq!(msg["error"]["code"], serde_json::json!(-32602), "{msg}");
    assert!(
        msg["error"]["message"]
            .as_str()
            .unwrap()
            .contains("skill 不在供给面"),
        "不可见的技能取不到：{msg}"
    );
}

/// 特权形态（多用户部署的超管、单 token、无鉴权）的同一组调用：private
/// 团队与他人个人库都读得到，尾星可存。
#[tokio::test]
async fn privileged_deployments_unchanged() {
    let (fx, [_rita, _wanda, _omar, _xu]) = multi().await;
    let sec = seed(
        &fx.lt,
        "team:sec",
        &format!("{KW} 私有团队样本"),
        MemoryType::Semantic,
    )
    .await;
    let rita_row = seed(
        &fx.lt,
        "personal:rita",
        &format!("{KW} 他人个人库样本"),
        MemoryType::Semantic,
    )
    .await;
    privileged_calls(&fx.app, Some(&bearer(BOOTSTRAP)), &sec, &rita_row).await;
    for single_token in [true, false] {
        let fx = plain_app(single_token).await;
        let sec = seed(
            &fx.lt,
            "team:sec",
            &format!("{KW} 私有团队样本"),
            MemoryType::Semantic,
        )
        .await;
        let rita_row = seed(
            &fx.lt,
            "personal:rita",
            &format!("{KW} 他人个人库样本"),
            MemoryType::Semantic,
        )
        .await;
        let auth = single_token.then(|| bearer(BOOTSTRAP));
        privileged_calls(&fx.app, auth.as_deref(), &sec, &rita_row).await;
    }
}

async fn privileged_calls(app: &axum::Router, auth: Option<&str>, sec: &str, rita_row: &str) {
    let search = tool_as(
        app,
        auth,
        "memory_search",
        serde_json::json!({ "query": KW, "scope": "team:sec" }),
    )
    .await;
    assert_eq!(
        hit_ids(&payload(&search)),
        vec![sec.to_string()],
        "private 团队照常可读"
    );
    let got = payload(
        &tool_as(
            app,
            auth,
            "memory_get",
            serde_json::json!({ "id": rita_row }),
        )
        .await,
    );
    assert_eq!(
        got["scope"],
        serde_json::json!("personal:rita"),
        "他人个人库照常可读"
    );
    let added = payload(
        &tool_as(
            app,
            auth,
            "memory_add",
            serde_json::json!({ "type": "semantic", "scope": "team:eng*", "body": "特权形态可存尾星的样本正文" }),
        )
        .await,
    );
    assert_eq!(
        added["scope"],
        serde_json::json!("team:eng*"),
        "尾星照常可存"
    );
}

/// 他人个人库上的读权不延伸到会话原文（wire 级）：xu 有 `personal:rita` 的
/// reader 行，读 rita 带 `lt:t:` 指针的记忆——持有行返回，会话原文条目是
/// missing 且无 content；库主本人经同一入口回溯得到原文。
#[tokio::test]
async fn shared_personal_library_hides_transcripts() {
    let (fx, [rita, _wanda, _omar, xu]) = multi().await;
    fx.lt
        .store
        .set_acl("personal:rita", "xu", Role::Reader)
        .await
        .unwrap();
    let content = "rita 的会话原文：密钥轮换定在周四。";
    fx.lt
        .capture_transcript(&NewTranscript {
            owner: "rita".into(),
            machine: "mac-r".into(),
            project: "lingtai".into(),
            session_id: "s-r".into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        })
        .await
        .unwrap();
    let rita_row = fx
        .lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:rita".into(),
            title: None,
            body: "rita 的记忆正文。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac-r:s-r:{}", content_hash16(content))],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();

    async fn entry(fx: &Fixture, auth: &str, id: &str) -> serde_json::Value {
        let got = payload(
            &tool(
                &fx.app,
                auth,
                "source_view",
                serde_json::json!({ "id": id }),
            )
            .await,
        );
        assert_eq!(got["memory"]["id"], serde_json::json!(id), "持有行返回");
        got["sources"][0].clone()
    }

    let e = entry(&fx, &bearer(&xu), &rita_row.id).await;
    assert_eq!(e["kind"], "transcript");
    assert_eq!(e["status"], "missing", "他人的会话原文折 missing");
    assert!(e["content"].is_null(), "不出原文");
    let e = entry(&fx, &bearer(&rita), &rita_row.id).await;
    assert_eq!(e["status"], "exact", "库主本人照常回溯");
    assert_eq!(e["content"], serde_json::json!(content));
}
