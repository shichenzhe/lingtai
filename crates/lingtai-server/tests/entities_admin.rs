//! M100（R4-A3，spec 2026-12-06-lingtai-m100-entity-management-design）集成测试：
//! 实体管理面四端点（`/api/entities` 清单/详情/补链/拆链）。
//!
//! 计划三项：①清单（total/别名聚合/degree/q 双侧命中/分页窗/空参 400）
//!   与详情（provenance 别名/溯源记忆摘要/404 双向）；②补链（归一终值/幂等/
//!   撞名 400/异目标 400/canonical 404）与拆链（204/404 双向/往返重链），
//!   含事件两 kind 断言；③Role 三级门（team scope reader/writer/admin
//!   矩阵、跨 personal 403、无鉴权态放行）。

mod common;

use common::{DataDir, create_user};

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_store::backend::Role;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

/// 多用户 router 的 bootstrap 超管 token（common 夹具入参）。
const BOOTSTRAP: &str = "tok-m100-entities-bootstrap";

/// 无鉴权起服（scope 归一回退 `personal:default`）。
fn entity_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    AppState {
        system_config: Default::default(),
        lt,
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
    }
}

/// 直落一条 active 语义记忆（溯源行——insert_relation 三方 scope 校验
/// 要求溯源记忆在场且同 scope），返回 id。
async fn add_mem(lt: &Lingtai, scope: &str, title: &str) -> String {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: Some(title.into()),
        body: format!("{title} 的正文（语义条目至少十个字符）"),
        confidence: 0.7,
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

async fn upsert_entity(lt: &Lingtai, name: &str, scope: &str) -> String {
    lt.store.upsert_entity(name, scope, None).await.unwrap()
}

/// 通用请求发射器（GET 无 body / POST 带 JSON / DELETE 无 body）。
async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let payload = serde_json::to_string(&body.unwrap_or(serde_json::Value::Null)).unwrap();
    app.clone()
        .oneshot(
            b.header("content-type", "application/json")
                .body(Body::from(payload))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn get(app: &axum::Router, uri: &str) -> axum::http::Response<Body> {
    send(app, "GET", uri, None, None).await
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// ①清单 + 详情（无鉴权态）。
#[tokio::test]
async fn entities_admin_list_detail_and_q_filter() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    let m1 = add_mem(&lt, "personal:default", "溯源一").await;
    let e_pg = upsert_entity(&lt, "postgresql", "personal:default").await;
    let e_zed = upsert_entity(&lt, "zed", "personal:default").await;
    upsert_entity(&lt, "ace", "personal:default").await;
    lt.store
        .link_entity_alias(&e_pg, "postgres", "personal:default", "dream.entity")
        .await
        .unwrap();
    lt.store
        .insert_relation(&e_pg, &e_zed, "pairs_with", &m1, "personal:default")
        .await
        .unwrap();

    // 清单：total/别名聚合/degree（pg=1 关系侧计数；无关系实体 degree=0）
    let resp = get(&app, "/api/entities?scope=personal:default").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["total"].as_u64(), Some(3), "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let pg = items.iter().find(|i| i["name"] == "postgresql").unwrap();
    assert_eq!(pg["aliases"], serde_json::json!(["postgres"]), "{pg}");
    assert_eq!(pg["degree"].as_u64(), Some(1));
    assert_eq!(pg["id"].as_str(), Some(e_pg.as_str()));
    // zed 作为 dst 同样 degree=1（无向两侧计数）；无关系的 ace degree=0
    let zed = items.iter().find(|i| i["name"] == "zed").unwrap();
    assert_eq!(zed["degree"].as_u64(), Some(1), "{zed}");
    let ace = items.iter().find(|i| i["name"] == "ace").unwrap();
    assert_eq!(ace["degree"].as_u64(), Some(0), "{ace}");

    // q 双侧命中：canonical 名 / 别名；无命中空集 total=0
    let resp = get(&app, "/api/entities?scope=personal:default&q=zed").await;
    let v = json_body(resp).await;
    assert_eq!(v["total"].as_u64(), Some(1), "{v}");
    let resp = get(&app, "/api/entities?scope=personal:default&q=postgre").await;
    let v = json_body(resp).await;
    assert_eq!(v["total"].as_u64(), Some(1), "{v}");
    assert_eq!(v["items"][0]["name"], "postgresql", "{v}");
    let resp = get(&app, "/api/entities?scope=personal:default&q=nomatch").await;
    let v = json_body(resp).await;
    assert_eq!(v["total"].as_u64(), Some(0), "{v}");

    // 分页窗：limit=1 + offset 旋转，三窗三不同行（窗在过滤后行集取）
    let mut seen = Vec::new();
    for off in 0..3 {
        let resp = get(
            &app,
            &format!("/api/entities?scope=personal:default&limit=1&offset={off}"),
        )
        .await;
        let v = json_body(resp).await;
        assert_eq!(v["items"].as_array().unwrap().len(), 1, "{v}");
        seen.push(v["items"][0]["name"].as_str().unwrap().to_string());
    }
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 3, "三窗三不同行：{seen:?}");

    // 空参守卫：显式空 q / 空 scope → 400
    let resp = get(&app, "/api/entities?scope=personal:default&q=%20").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = get(&app, "/api/entities?scope=%20").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 详情：provenance 别名（source=dream.entity）/ 溯源记忆摘要 / degree
    let resp = get(
        &app,
        &format!("/api/entities/{e_pg}?scope=personal:default"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["name"], "postgresql", "{v}");
    let aliases = v["aliases"].as_array().unwrap();
    assert_eq!(aliases.len(), 1);
    assert_eq!(aliases[0]["alias"], "postgres");
    assert_eq!(aliases[0]["source"], "dream.entity");
    assert!(
        aliases[0]["created_at"].as_str().is_some(),
        "{}",
        aliases[0]
    );
    let rels = v["relations"].as_array().unwrap();
    assert_eq!(rels.len(), 1, "{v}");
    assert_eq!(rels[0]["predicate"], "pairs_with");
    assert_eq!(rels[0]["source_memory"]["id"], m1.as_str(), "{}", rels[0]);
    assert_eq!(rels[0]["source_memory"]["status"], "active");
    assert_eq!(v["degree"].as_u64(), Some(1));

    // 详情 404 双向：不存在 id / 实体不在声明 scope
    let resp = get(&app, "/api/entities/01NOPE?scope=personal:default").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = get(&app, &format!("/api/entities/{e_pg}?scope=personal:other")).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

/// ②补链/拆链 + 事件两 kind（无鉴权态；actor 走 x-lingtai-actor 缺省）。
#[tokio::test]
async fn entities_admin_alias_add_delete_and_events() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    let m1 = add_mem(&lt, "personal:default", "溯源").await;
    let e_pg = upsert_entity(&lt, "postgresql", "personal:default").await;
    let e_zed = upsert_entity(&lt, "zed", "personal:default").await;
    lt.store
        .link_entity_alias(&e_zed, "zed-editor", "personal:default", "dream.entity")
        .await
        .unwrap();

    // 补链：200 归一终值 + resolve 生效 + 事件落库
    let resp = send(
        &app,
        "POST",
        &format!("/api/entities/{e_pg}/aliases?scope=personal:default"),
        None,
        Some(serde_json::json!({ "alias": "Postgres" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["alias"], "postgres", "{v}");
    assert_eq!(
        lt.store
            .resolve_entity_alias("postgres", "personal:default")
            .await
            .unwrap()
            .as_deref(),
        Some(e_pg.as_str())
    );
    let evs = lt
        .store
        .list_events_by_kind("entities.alias_linked", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload["entity_id"], e_pg.as_str(), "{evs:?}");
    assert_eq!(evs[0].payload["alias"], "postgres");
    assert_eq!(evs[0].payload["source"], "human:anonymous");

    // 幂等同目标 no-op：仍 200（事件不重复落——no-op 不补事件是
    // DAO 幂等语义的自然结果，审计只记真实变更轮）
    let resp = send(
        &app,
        "POST",
        &format!("/api/entities/{e_pg}/aliases?scope=personal:default"),
        None,
        Some(serde_json::json!({ "alias": "postgres" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let evs = lt
        .store
        .list_events_by_kind("entities.alias_linked", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "幂等 no-op 不落第二事件：{evs:?}");

    // 撞 canonical 名 → 400；异目标已链 → 400；canonical 不存在 → 404
    let resp = send(
        &app,
        "POST",
        &format!("/api/entities/{e_pg}/aliases?scope=personal:default"),
        None,
        Some(serde_json::json!({ "alias": "zed" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = send(
        &app,
        "POST",
        &format!("/api/entities/{e_pg}/aliases?scope=personal:default"),
        None,
        Some(serde_json::json!({ "alias": "zed-editor" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = send(
        &app,
        "POST",
        "/api/entities/01NOPE/aliases?scope=personal:default",
        None,
        Some(serde_json::json!({ "alias": "ghost" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 拆链：204 + resolve 失效 + 详情别名空 + 事件
    let resp = send(
        &app,
        "DELETE",
        &format!("/api/entities/{e_pg}/aliases/postgres?scope=personal:default"),
        None,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        lt.store
            .resolve_entity_alias("postgres", "personal:default")
            .await
            .unwrap(),
        None
    );
    let evs = lt
        .store
        .list_events_by_kind("entities.alias_unlinked", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload["canonical_id"], e_pg.as_str());

    // 拆链 404 双向：别名不存在 / 实体不存在
    let resp = send(
        &app,
        "DELETE",
        &format!("/api/entities/{e_pg}/aliases/postgres?scope=personal:default"),
        None,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = send(
        &app,
        "DELETE",
        "/api/entities/01NOPE/aliases/x?scope=personal:default",
        None,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 拆链校验归属：别名挂在同 scope 的别的 canonical id 上（zed-editor
    // → zed）→ 以 postgresql 的名义拆答 404，别名原样保留、不落事件
    let resp = send(
        &app,
        "DELETE",
        &format!("/api/entities/{e_pg}/aliases/zed-editor?scope=personal:default"),
        None,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        lt.store
            .resolve_entity_alias("zed-editor", "personal:default")
            .await
            .unwrap()
            .as_deref(),
        Some(e_zed.as_str()),
        "越归属拆链不得动别名"
    );
    let evs = lt
        .store
        .list_events_by_kind("entities.alias_unlinked", 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "越归属拆链不落事件：{evs:?}");

    // 往返重链（误合并纠错闭环）+ 详情别名终态
    let resp = send(
        &app,
        "POST",
        &format!("/api/entities/{e_pg}/aliases?scope=personal:default"),
        None,
        Some(serde_json::json!({ "alias": "pg" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = get(
        &app,
        &format!("/api/entities/{e_pg}?scope=personal:default"),
    )
    .await;
    let v = json_body(resp).await;
    let aliases = v["aliases"].as_array().unwrap();
    assert_eq!(aliases.len(), 1);
    assert_eq!(aliases[0]["alias"], "pg");
    assert_eq!(aliases[0]["source"], "human:anonymous");
    let _ = m1;
}

/// ③Role 三级门：team scope reader 读 200 写 403 删 403；writer 写 200
/// 删 403；admin 删 204；跨 personal 403；无 scope 缺省本人 personal。
#[tokio::test]
async fn entities_admin_role_gates() {
    let dir = DataDir::new();
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);
    let alice = create_user(&app, BOOTSTRAP, "m100-alice").await;

    // team:eng 夹具（bootstrap 身份直落）+ alice 三级授权
    let m1 = add_mem(&lt, "team:eng", "溯源").await;
    let e_pg = upsert_entity(&lt, "postgresql", "team:eng").await;
    lt.store
        .link_entity_alias(&e_pg, "postgres", "team:eng", "dream.entity")
        .await
        .unwrap();
    lt.store
        .set_acl("team:eng", "m100-alice", Role::Reader)
        .await
        .unwrap();

    let list_uri = "/api/entities?scope=team:eng";
    let add_uri = format!("/api/entities/{e_pg}/aliases?scope=team:eng");
    let del_uri = format!("/api/entities/{e_pg}/aliases/postgres?scope=team:eng");

    // reader：读 200 / 写 403 / 删 403
    let resp = send(&app, "GET", list_uri, Some(&alice), None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = send(
        &app,
        "POST",
        &add_uri,
        Some(&alice),
        Some(serde_json::json!({ "alias": "pg" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = send(&app, "DELETE", &del_uri, Some(&alice), None).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 升 writer：写 200 / 删 403
    lt.store
        .set_acl("team:eng", "m100-alice", Role::Writer)
        .await
        .unwrap();
    let resp = send(
        &app,
        "POST",
        &add_uri,
        Some(&alice),
        Some(serde_json::json!({ "alias": "pg" })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = send(&app, "DELETE", &del_uri, Some(&alice), None).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 升 admin：删 204
    lt.store
        .set_acl("team:eng", "m100-alice", Role::Admin)
        .await
        .unwrap();
    let resp = send(&app, "DELETE", &del_uri, Some(&alice), None).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // 跨 personal：alice 查 bob（未授权 scope）→ 403
    let resp = send(
        &app,
        "GET",
        "/api/entities?scope=personal:default",
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 无 scope 缺省：alice 本人 personal 空清单 200（缺省 personal 归一）
    let resp = send(&app, "GET", "/api/entities", Some(&alice), None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["total"].as_u64(), Some(0), "{v}");
    let _ = m1;
}
