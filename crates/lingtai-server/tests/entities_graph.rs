//! M89（D3，spec 2026-11-28-lingtai-m89-entity-graph）集成测试：
//! `GET /api/graph/entities` 实体图谱邻域查询面（TDD——实现与测试同步，
//! 夹具沿 tests/graph.rs M23 先例精简）。
//!
//! 计划五项：①正常邻域 + degree 无向计数（nodes/edges 形态、有向边
//! 不折叠、hops 缺省 1）②seed 双 miss（canonical + 别名）→ 404
//! （R-M89-3：判定源在 core `Option` 返回）③别名 seed 解析到 canonical
//! ④hops 越界 400（resolve_graph_hops 复用）⑤ACL——多用户 scope
//! denied 403（graph_view guard 同款）。命中无关系 → 200 单节点
//! degree=0 空态并入①。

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
use lingtai_store::backend::NewEdge;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

/// 测试⑤多用户 router 的 bootstrap 超管 token（common 夹具入参）。
const BOOTSTRAP: &str = "tok-t9-entities-bootstrap";

/// 无鉴权起服（scope 归一回退 `personal:default`——graph_view 同款缺省）。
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

/// 直落一条 active 语义记忆（溯源行——insert_relation 三方 scope 校验要求
/// 溯源记忆在场且同 scope），返回 id。
async fn add_mem(lt: &Lingtai, scope: &str, title: &str) -> String {
    add_mem_opt_ttl(lt, scope, title, None).await
}

/// [`add_mem`] 的可选 TTL 形态（M93 T5）：`expires_at` 经 [`Lingtai::add`]
/// 写入单点归一（M85 R-M85-3——不绕过归一直写库）。
async fn add_mem_opt_ttl(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    expires_at: Option<&str>,
) -> String {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: Some(title.into()),
        body: format!("{title} 的正文（语义条目至少十个字符）"),
        confidence: 0.7,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: expires_at.map(str::to_string),
        trigger_at: None,
        fired_at: None,
    })
    .await
    .unwrap()
    .id
}

/// 同 src 边集全换（M23 记忆面夹具——tests/graph.rs 同款手法）。
async fn set_edges(lt: &Lingtai, src: &str, dsts: &[(&str, f64, &str)]) {
    let edges: Vec<NewEdge> = dsts
        .iter()
        .map(|(d, w, r)| NewEdge {
            dst_id: d.to_string(),
            weight: *w,
            reason: r.to_string(),
        })
        .collect();
    lt.store.replace_edges(src, &edges).await.unwrap();
}

/// 建实体（归一名返回 id 由调用方经 entities_for 查——upsert_entity 返回
/// id 直用）。
async fn upsert_entity(lt: &Lingtai, name: &str, scope: &str) -> String {
    lt.store.upsert_entity(name, scope, None).await.unwrap()
}

async fn get(app: &axum::Router, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn get_bearer(app: &axum::Router, uri: &str, token: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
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

// ---- ①正常邻域 + degree 无向计数 + 空态单节点 ----

#[tokio::test]
async fn entity_graph_api_neighborhood_degree_and_empty_state() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    let m1 = add_mem(&lt, "personal:default", "溯源一").await;
    let m2 = add_mem(&lt, "personal:default", "溯源二").await;
    let e_lingtai = upsert_entity(&lt, "lingtai", "personal:default").await;
    let e_pg = upsert_entity(&lt, "pg", "personal:default").await;
    let e_deploy = upsert_entity(&lt, "deployment", "personal:default").await;
    // 有向两条：lingtai --uses--> pg；deployment --depends_on--> pg
    lt.store
        .insert_relation(&e_lingtai, &e_pg, "uses", &m1, "personal:default")
        .await
        .unwrap();
    lt.store
        .insert_relation(&e_deploy, &e_pg, "depends_on", &m2, "personal:default")
        .await
        .unwrap();

    // 缺省 hops=1，seed=lingtai：域内 lingtai+pg（deployment 是 pg 的
    // 对端、lingtai 的 2 跳点不在）；degree = **子图内**无向度数（R-M89-4）
    // ——1 跳子图只有 uses 一条边，两节点各 1（depends_on 属 2 跳域）
    let resp = get(&app, "/api/graph/entities?seed=lingtai").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let nodes = v["nodes"].as_array().expect("nodes 数组");
    assert_eq!(nodes.len(), 2, "1 跳域 = seed + pg：{v}");
    for n in nodes {
        let deg = match n["name"].as_str().unwrap() {
            "lingtai" | "pg" => 1, // 子图内唯一 uses 边两端
            other => panic!("意外节点 {other}：{v}"),
        };
        assert_eq!(n["degree"].as_u64(), Some(deg), "degree：{v}");
        assert!(n["id"].is_string() && n["type"].is_null(), "wire 键：{v}");
    }
    let edges = v["edges"].as_array().expect("edges 数组");
    assert_eq!(edges.len(), 1, "1 跳域只有 uses 边：{v}");
    assert_eq!(edges[0]["predicate"].as_str(), Some("uses"), "{v}");
    assert_eq!(
        edges[0]["source_memory_id"].as_str(),
        Some(m1.as_str()),
        "{v}"
    );

    // hops=2：deployment 进域（lingtai→pg→deployment 二跳）——子图两
    // 条边，pg 子图内 degree 升到 2（uses + depends_on 都在域内）
    let resp = get(&app, "/api/graph/entities?seed=lingtai&hops=2").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v2 = json_body(resp).await;
    assert_eq!(v2["nodes"].as_array().unwrap().len(), 3, "2 跳域：{v2}");
    assert_eq!(v2["edges"].as_array().unwrap().len(), 2, "两 edges：{v2}");
    let pg_deg = v2["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"].as_str() == Some("pg"))
        .expect("pg 在 2 跳域")["degree"]
        .as_u64();
    assert_eq!(pg_deg, Some(2), "2 跳子图内 pg degree=2：{v2}");

    // 空态：seed 实体存在但无边（deployment 无出边外的 1 跳邻接……
    // deployment 有 depends_on→pg 一条边，改用孤立实体验证）
    add_mem(&lt, "personal:default", "溯源三").await;
    upsert_entity(&lt, "orphan", "personal:default").await;
    let resp = get(&app, "/api/graph/entities?seed=orphan").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v3 = json_body(resp).await;
    let nodes = v3["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1, "孤立实体单节点：{v3}");
    assert_eq!(nodes[0]["name"].as_str(), Some("orphan"), "{v3}");
    assert_eq!(nodes[0]["degree"].as_u64(), Some(0), "孤立 degree=0：{v3}");
    assert_eq!(v3["edges"].as_array().unwrap().len(), 0, "无 edges：{v3}");
}

// ---- ②seed 双 miss → 404 ----

#[tokio::test]
async fn entity_graph_api_seed_double_miss_404() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let app = build_router(state);

    // 空实体库：canonical 与别名双 miss
    let resp = get(&app, "/api/graph/entities?seed=nosuch").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("nosuch"),
        "错误文案含 seed 名：{v}"
    );
}

// ---- ③别名 seed 解析到 canonical ----

#[tokio::test]
async fn entity_graph_api_alias_seed_resolves_canonical() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    let m = add_mem(&lt, "personal:default", "溯源").await;
    let e_pg = upsert_entity(&lt, "pg", "personal:default").await;
    let e_lingtai = upsert_entity(&lt, "lingtai", "personal:default").await;
    lt.store
        .insert_relation(&e_lingtai, &e_pg, "uses", &m, "personal:default")
        .await
        .unwrap();
    // 别名：postgresql → pg（canonical）
    lt.store
        .link_entity_alias(&e_pg, "postgresql", "personal:default", "dream.entity")
        .await
        .unwrap();

    // seed=别名 → 解析 canonical pg → 邻域（pg+lingtai，uses 边）
    let resp = get(&app, "/api/graph/entities?seed=postgresql").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let names: Vec<&str> = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"pg"), "canonical pg 在域内：{v}");
    assert!(
        !names.contains(&"postgresql"),
        "别名不作为节点名出现（wire 报 canonical）：{v}"
    );
}

// ---- ④hops 越界 400 ----

#[tokio::test]
async fn entity_graph_api_hops_validation() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);
    upsert_entity(&lt, "lingtai", "personal:default").await;

    for bad in [0u32, 3] {
        let resp = get(
            &app,
            &format!("/api/graph/entities?seed=lingtai&hops={bad}"),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "hops={bad}");
        let v = json_body(resp).await;
        assert!(v["error"].as_str().unwrap().contains("hops"), "{v}");
    }
}

// ---- ⑤ACL：denied 403 + 正向显式 scope 200（快审 F7 补）----

#[tokio::test]
async fn entity_graph_api_acl_denied_and_positive_explicit_scope() {
    let dir = DataDir::new();
    // common 夹具的多用户 router（bootstrap 超管；graph.rs ④同款）
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);
    let alice = create_user(&app, BOOTSTRAP, "t9-alice").await;

    // alice 的 token 查 bob 的 personal scope → denied 403（graph_view
    // guard 同款；无鉴权面回退 personal:default 不受影响——①已覆盖）
    let resp = get_bearer(
        &app,
        "/api/graph/entities?seed=lingtai&scope=personal:bob",
        &alice,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 正向：alice 查**自己的**显式 scope → 200（防 guard 接线过宽回归
    //——只有 denied 方向的断言盖不住「显式 scope 恒 403」的接线错）
    let m = add_mem(&lt, "personal:t9-alice", "溯源").await;
    let e = upsert_entity(&lt, "lingtai", "personal:t9-alice").await;
    let e2 = upsert_entity(&lt, "pg", "personal:t9-alice").await;
    lt.store
        .insert_relation(&e, &e2, "uses", &m, "personal:t9-alice")
        .await
        .unwrap();
    let resp = get_bearer(
        &app,
        "/api/graph/entities?seed=lingtai&scope=personal:t9-alice",
        &alice,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["nodes"].as_array().unwrap().len(), 2, "{v}");
}

// ---- ⑥别名引用下的实体删除被 FK 拒（快审 F1 收口形态）----
//
// 快审 F1 的「孤儿别名 → 200 空子图」在 FK 现实下**不可达**：
// entity_aliases 对 entities(id) 的 FK（无 CASCADE）拒绝删除被引用的
// canonical——孤儿别名无法经 DELETE 产生（M56 purge 的真风险是被 FK
// 卡死整个事务，已由 user_export_purge 的扩测锁定修复）。本测锁住
// 「FK 拒删」这一数据层不变量本身（门面侧孤儿防御保留为纵深——PG
// 侧/未来 schema 演进下仍有价值）。

#[tokio::test]
async fn entity_graph_api_alias_fk_blocks_canonical_delete() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    let e = upsert_entity(&lt, "pg", "personal:default").await;
    lt.store
        .link_entity_alias(&e, "postgresql", "personal:default", "dream.entity")
        .await
        .unwrap();
    {
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        let r = conn.execute("DELETE FROM entities WHERE id = ?1", rusqlite::params![e]);
        assert!(
            r.is_err(),
            "被别名引用的 canonical 删除应被 FK 拒（无 CASCADE）——孤儿别名不可经此路径产生"
        );
    }

    // 别名仍解析正常（canonical 未被删掉）：200 单节点而非 404
    let resp = get(&app, "/api/graph/entities?seed=postgresql").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["nodes"].as_array().unwrap().len(), 1, "单节点 seed：{v}");
}

// ---- ⑦TTL 过期源记忆的边从两邻域面隐身（M93 T5，R-M93-2/M85-a）----
//
// graph_hits 已滤（M85 快审 F2），本测锁两个装配面：`entity_neighborhood`
// （按 source_memory_id）与 `/api/graph` M23 记忆面（边两端即记忆——
// DAO 返回面适配）。口径：expires_at 非空且 ≤ now 即隐身；解析失败
// fail-open 不滤；滤边不滤 seed 孤点。

#[tokio::test]
async fn neighborhood_hides_edges_from_expired_memories() {
    let dir = DataDir::new();
    let state = entity_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    // ---- 夹具：实体面（M89）----
    // 溯源两条：m_old 带 TTL 已过（2020-01-01）、m_live 永续；seed 实体
    // lingtai 各连一条边（对端 legacy 仅过期源触达、pg 在期源触达）
    let m_old = add_mem_opt_ttl(
        &lt,
        "personal:default",
        "过期溯源",
        Some("2020-01-01T00:00:00Z"),
    )
    .await;
    let m_live = add_mem(&lt, "personal:default", "在期溯源").await;
    let e_seed = upsert_entity(&lt, "lingtai", "personal:default").await;
    let e_legacy = upsert_entity(&lt, "legacy", "personal:default").await;
    let e_pg = upsert_entity(&lt, "pg", "personal:default").await;
    lt.store
        .insert_relation(
            &e_seed,
            &e_legacy,
            "replaced_by",
            &m_old,
            "personal:default",
        )
        .await
        .unwrap();
    lt.store
        .insert_relation(&e_seed, &e_pg, "uses", &m_live, "personal:default")
        .await
        .unwrap();

    // ---- 夹具：记忆面（M23）----
    // m_live 为种子挂三条边：过期端点 m_old、在期 m_peer、在期 m_dirty
    //（后者稍后直写脏 expires_at 验 fail-open）
    let m_peer = add_mem(&lt, "personal:default", "在期对端").await;
    let m_dirty = add_mem(&lt, "personal:default", "脏 TTL 对端").await;
    set_edges(
        &lt,
        &m_live,
        &[
            (&m_old, 0.8, "dream:link"),
            (&m_peer, 0.7, "rule:knn"),
            (&m_dirty, 0.6, "dream:merge"),
        ],
    )
    .await;

    // ---- 实体面断言：过期源边与对端隐身，在期源照常 ----
    let resp = get(&app, "/api/graph/entities?seed=lingtai").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let names: Vec<&str> = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert!(!names.contains(&"legacy"), "过期源对端不出现：{v}");
    assert!(
        names.contains(&"lingtai") && names.contains(&"pg"),
        "seed 与在期源对端照常：{v}"
    );
    let edges = v["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1, "仅剩 uses 边：{v}");
    assert_eq!(edges[0]["predicate"].as_str(), Some("uses"), "{v}");
    assert_eq!(
        edges[0]["source_memory_id"].as_str(),
        Some(m_live.as_str()),
        "{v}"
    );
    for n in v["nodes"].as_array().unwrap() {
        assert_eq!(n["degree"].as_u64(), Some(1), "滤后子图内两节点各 1：{v}");
    }

    // 滤边不滤 seed 孤点：legacy 的唯一邻边被剔 → seed 单节点 degree=0
    //（而非 404 / 整块消失——查询正确性优先）
    let resp = get(&app, "/api/graph/entities?seed=legacy").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let nodes = v["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1, "seed 孤点保留：{v}");
    assert_eq!(nodes[0]["name"].as_str(), Some("legacy"), "{v}");
    assert_eq!(nodes[0]["degree"].as_u64(), Some(0), "{v}");
    assert_eq!(v["edges"].as_array().unwrap().len(), 0, "{v}");

    // ---- 记忆面断言（/api/graph，按其 DTO：nodes[{id}]/edges[{src,dst}]）----
    let resp = get(&app, &format!("/api/graph?seed={m_live}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let node_ids: Vec<&str> = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(!node_ids.contains(&m_old.as_str()), "过期端点不成节点：{v}");
    assert!(
        node_ids.contains(&m_live.as_str()) && node_ids.contains(&m_peer.as_str()),
        "种子与在期对端照常：{v}"
    );
    let graph_edges = v["edges"].as_array().unwrap();
    assert_eq!(graph_edges.len(), 2, "m_old 边被剔、m_peer/m_dirty 在：{v}");
    for e in graph_edges {
        for side in ["src", "dst"] {
            assert_ne!(
                e[side].as_str(),
                Some(m_old.as_str()),
                "过期端点的边不外泄：{v}"
            );
        }
    }

    // 过期记忆为种子：触达边全剔 → 空态 200（非 404——handler 存在性
    // 判定走 get 直取，M85「TTL = 检索不可见而非不存在」口径；本面
    // 无边即无节点是 M23 既有语义）
    let resp = get(&app, &format!("/api/graph?seed={m_old}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        (
            v["nodes"].as_array().unwrap().len(),
            v["edges"].as_array().unwrap().len()
        ),
        (0, 0),
        "过期种子回到无边空态：{v}"
    );

    // ---- fail-open：脏 expires_at（绕过写入面直写）解析失败不滤 ----
    {
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        conn.execute(
            "UPDATE memories SET expires_at = 'not-a-time' WHERE id = ?1",
            rusqlite::params![m_dirty],
        )
        .unwrap();
    }
    let resp = get(&app, &format!("/api/graph?seed={m_live}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let node_ids: Vec<&str> = v["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert!(
        node_ids.contains(&m_dirty.as_str()),
        "脏 TTL 解析失败 fail-open 不滤（记忆面）：{v}"
    );
    // 实体面同口径：脏 TTL 源的边照常
    lt.store
        .insert_relation(&e_seed, &e_legacy, "mentions", &m_dirty, "personal:default")
        .await
        .unwrap();
    let resp = get(&app, "/api/graph/entities?seed=lingtai").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let preds: Vec<&str> = v["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["predicate"].as_str().unwrap())
        .collect();
    assert!(
        preds.contains(&"mentions"),
        "脏 TTL 解析失败 fail-open 不滤（实体面）：{v}"
    );
}

// ---- ⑧实体图谱 UI 页 /graph/entities（2026-12-01 UI 补全第二批）----
//
// 清单视图（scope 归一 + 实体行 seed 链接）/ 邻域视图（节点表 seed
// 加粗 + 有向关系表 + 溯源记忆下钻链接）/ 双 miss 404 页 / hops 越界
// 400 页 / scope Reader 门 403（UI 皮）/ 普通用户 personal_default
// 归一空态。

#[tokio::test]
async fn entities_ui_list_neighborhood_and_guards() {
    let dir = DataDir::new();
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);
    let alice = create_user(&app, BOOTSTRAP, "t9-ui-alice").await;

    // 播种：bootstrap 域（personal:default）两实体 + 一条有向关系
    let m = add_mem(&lt, "personal:default", "溯源记忆行").await;
    let e1 = upsert_entity(&lt, "lingtai", "personal:default").await;
    let e2 = upsert_entity(&lt, "postgres", "personal:default").await;
    lt.store
        .insert_relation(&e1, &e2, "stores", &m, "personal:default")
        .await
        .unwrap();

    // 清单视图（超管缺省 scope 归一 → personal:default）：两实体行 +
    // seed 链接（urlencode 冒号）
    let resp = get_bearer(&app, "/graph/entities", BOOTSTRAP).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("实体清单"), "页题：{page}");
    assert!(
        page.contains("href=\"/graph/entities?scope=personal%3Adefault&seed=lingtai\""),
        "seed 链接：{page}"
    );
    assert!(page.contains("postgres"));

    // 邻域视图：节点表（seed 加粗）+ 关系表（predicate code + 溯源记忆
    // 下钻链接）
    let resp = get_bearer(
        &app,
        "/graph/entities?scope=personal%3Adefault&seed=lingtai",
        BOOTSTRAP,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("实体邻域"), "页题：{page}");
    assert!(
        page.contains(
            "<strong><a href=\"/graph/entities?scope=personal%3Adefault&seed=lingtai&hops=1\">lingtai</a></strong>"
        ),
        "seed 加粗链接（缺省 1 跳）：{page}"
    );
    assert!(page.contains("postgres"));
    assert!(page.contains("<code>stores</code>"), "predicate 在场");
    assert!(
        page.contains(&format!("href=\"/memories/{m}\"")),
        "溯源记忆下钻链接：{page}"
    );

    // 双 miss seed → 404 页（实体专属文案）
    let resp = get_bearer(&app, "/graph/entities?seed=nosuch-entity-xyz", BOOTSTRAP).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert!(body_string(resp).await.contains("未找到该实体"));

    // hops 越界 → 400 页（resolve_graph_hops 复用，REST 同款域）
    let resp = get_bearer(&app, "/graph/entities?seed=lingtai&hops=3", BOOTSTRAP).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // alice 访问 bootstrap 域 scope → 403 UI 页（Reader 门）
    let resp = get_bearer(&app, "/graph/entities?scope=personal%3Adefault", &alice).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // alice 不带 scope：归一本人 personal:t9-ui-alice → 清单空态
    let resp = get_bearer(&app, "/graph/entities", &alice).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains("personal:t9-ui-alice"),
        "归一本人 scope：{page}"
    );
    assert!(page.contains("暂无实体"), "空态文案：{page}");
}

// ---- ⑨M97 Task 4：实体页 en 渲染（Rust 保留页服务端键化路径）----
//
// cookie lt-lang=en → 清单/邻域/404 三视图英文文案 + `<html lang="en">`
// （zh 断言已由 ⑧ 锁定——本用例锁 en 分支的端到端接线）。

#[tokio::test]
async fn entities_ui_en_rendering() {
    let dir = DataDir::new();
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);
    let m = add_mem(&lt, "personal:default", "溯源记忆行").await;
    let e1 = upsert_entity(&lt, "lingtai", "personal:default").await;
    let e2 = upsert_entity(&lt, "postgres", "personal:default").await;
    lt.store
        .insert_relation(&e1, &e2, "stores", &m, "personal:default")
        .await
        .unwrap();

    // 清单视图：页题/表头/计数行 en
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/graph/entities")
                .header("cookie", "lt-lang=en")
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("<html lang=\"en\">"), "lang 属性：{page}");
    assert!(page.contains("Entities · LingTai"), "页题 en：{page}");
    assert!(page.contains("<th>Entity name</th>"), "表头 en：{page}");
    assert!(
        page.contains("2 entities (from the dream entity pass"),
        "计数行 en：{page}"
    );

    // 邻域视图：表头 + 溯源记忆列 en
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/graph/entities?scope=personal%3Adefault&seed=lingtai")
                .header("cookie", "lt-lang=en")
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let page = body_string(resp).await;
    assert!(
        page.contains("Entity neighborhood · LingTai"),
        "邻域页题 en：{page}"
    );
    assert!(
        page.contains("<th>Source entity</th>"),
        "关系表头 en：{page}"
    );
    assert!(page.contains("Nodes (1 hops)"), "节点 h2 en：{page}");

    // 双 miss 404：实体专属文案 en
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/graph/entities?seed=nosuch-entity-xyz")
                .header("cookie", "lt-lang=en")
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let page = body_string(resp).await;
    assert!(page.contains("Entity not found"), "404 h1 en：{page}");
    assert!(page.contains("Not found · LingTai"), "404 页题 en：{page}");
}

// ---- ⑩M97 终审 F-1：图谱 403 页壳语言随请求（原 page() 硬编码 zh 壳
// 嵌英文正文；现 page_named 直传 lang——en cookie 下壳导航组/页题/正文
// 全 en，zh 零漂移由 ⑧ 的缺省断言盖）。 ----

#[tokio::test]
async fn entities_ui_forbidden_en_shell() {
    let dir = DataDir::new();
    let (app, _lt) = common::authed_test_app(dir.path(), BOOTSTRAP);
    let alice = create_user(&app, BOOTSTRAP, "t9-ui-403-alice").await;

    // alice 访问 bootstrap 域 scope → 403 UI 页 + en cookie → 壳全 en
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/graph/entities?scope=personal%3Adefault")
                .header("cookie", "lt-lang=en")
                .header("authorization", format!("Bearer {alice}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let page = body_string(resp).await;
    assert!(page.contains("<html lang=\"en\">"), "壳 lang en：{page}");
    assert!(page.contains("Forbidden · LingTai"), "403 页题 en：{page}");
    // 英文导航组（壳换译的代表锚点：memories/transcripts 两链接）
    assert!(page.contains(">Memories</a>"), "导航 en：{page}");
    assert!(page.contains(">Sessions</a>"), "导航 en：{page}");
    assert!(page.contains("permission required"), "403 h1 en：{page}");
    // zh 壳不残留（导航组与页题）
    for zh in [
        "<html lang=\"zh\"",
        ">记忆</a>",
        ">会话</a>",
        "无权限 · 灵台",
    ] {
        assert!(!page.contains(zh), "zh 壳 {zh:?} 不应残留：{page}");
    }
}
