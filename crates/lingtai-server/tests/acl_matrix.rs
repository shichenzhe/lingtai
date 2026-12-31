//! M9-T3 ACL 执行面集成测试（oneshot 驱动真实 router；tempdir 作 data_dir）。
//!
//! 矩阵逐格：alice(reader@team:x) 读通写 403；bob(writer@team:x) 写通
//! 裁决 403；carol(admin@team:x) 全通；eve（无行）走默认策略（team reader /
//! personal 私有）；root 超管旁路。actor 贯穿（R-M9-5）：有身份模式
//! versions/events 记 `human:<user>`（x-lingtai-actor 头与 UI 表单字段被
//! 忽略——防伪造）；无鉴权模式头/表单/固定 actor 照旧（M8 前行为兼容）。
//! 单 token 模式恒超管全通（兼容铁则）。
//!
//! 分工：tests/serve.rs（无鉴权全量行为）与 tests/acl.rs（ACL 管理面）零
//! 改动；本文件只锁多用户执行面增量。
//! M15 夹具迁移：多用户身份走 `db_backed` 生产形态 + bootstrap 超管经
//! `POST /api/users` 建号（token 服务端生成一次性取回），旧
//! `AuthIdentities::multi` 静态表退役——断言面不变。

// 两个矩阵用例复用公共夹具（tests/common/mod.rs `authed_test_app`）。
mod common;

use common::{DataDir, create_user_via_api};

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{
    AppState, build_router, build_router_with_auth, build_router_with_identities,
};
use lingtai_store::backend::{Role, Visibility};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参；建号用）。
const BOOTSTRAP: &str = "tok-t3-bootstrap";

/// 起服态：先落 team:x 三角色 ACL 行（alice=reader / bob=writer /
/// carol=admin），再组装 AppState（default_scope = team:x——无 scope 请求
/// 的写落点，与生产缺省 personal:default 同一回填机制）。
async fn seeded_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    lt.store
        .set_acl("team:x", "alice", Role::Reader)
        .await
        .unwrap();
    lt.store
        .set_acl("team:x", "bob", Role::Writer)
        .await
        .unwrap();
    lt.store
        .set_acl("team:x", "carol", Role::Admin)
        .await
        .unwrap();
    let backend = Arc::new(DirectBackend::new(lt.clone(), "team:x", "default", None));
    AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "team:x".into(),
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

/// 直落一条记忆（绕过 HTTP 造数），返回 id。
async fn seed_mem(lt: &Lingtai, scope: &str, body: &str, status: MemoryStatus) -> String {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: Some("矩阵测试条目".into()),
            body: body.into(),
            confidence: 0.8,
            status,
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
    m.id
}

/// 五用户 token 组（服务端生成，一次性取回）。
struct Ids {
    alice: String,
    bob: String,
    carol: String,
    eve: String,
    root: String,
}

/// DB 建号起多用户 router（M15 夹具迁移，替代旧 `multi` 静态表）：
/// alice/bob/carol/eve（普通）+ root（is_admin）经 `POST /api/users`
/// 建号——生产同链路；ACL 种子行由调用方先行落库（seeded_state）。
async fn multi_router(state: AppState) -> (axum::Router, Ids) {
    let lt = Arc::clone(&state.lt);
    let app = build_router_with_identities(
        state,
        Some(AuthIdentities::db_backed(Some(BOOTSTRAP.into()), lt)),
    );
    let ids = Ids {
        alice: create_user_via_api(&app, BOOTSTRAP, "alice", false).await,
        bob: create_user_via_api(&app, BOOTSTRAP, "bob", false).await,
        carol: create_user_via_api(&app, BOOTSTRAP, "carol", false).await,
        eve: create_user_via_api(&app, BOOTSTRAP, "eve", false).await,
        root: create_user_via_api(&app, BOOTSTRAP, "root", true).await,
    };
    (app, ids)
}

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, String)],
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, v.as_str());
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

/// Bearer + JSON content-type 双头。
fn auth_json(tok: &str) -> Vec<(&'static str, String)> {
    vec![
        ("authorization", format!("Bearer {tok}")),
        ("content-type", "application/json".to_string()),
    ]
}

/// Bearer 单头（GET 用）。
fn auth(tok: &str) -> Vec<(&'static str, String)> {
    vec![("authorization", format!("Bearer {tok}"))]
}

/// UI cookie 通道 + 表单 content-type。
fn cookie_json(tok: &str) -> Vec<(&'static str, String)> {
    vec![
        ("cookie", format!("lingtai_auth={tok}")),
        ("content-type", "application/json".to_string()),
    ]
}

fn cookie_form(tok: &str) -> Vec<(&'static str, String)> {
    vec![
        ("cookie", format!("lingtai_auth={tok}")),
        (
            "content-type",
            "application/x-www-form-urlencoded".to_string(),
        ),
    ]
}

/// versions 尾条 actor（断言审计串）。
async fn last_actor(app: &axum::Router, tok: &str, id: &str) -> String {
    let resp = req(
        app,
        "GET",
        &format!("/api/memories/{id}/versions"),
        &auth(tok),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    v.as_array().unwrap().last().unwrap()["actor"]
        .as_str()
        .unwrap()
        .to_string()
}

// ---- 矩阵：reader（alice@team:x）读通、写/裁决 403 ----

#[tokio::test]
async fn matrix_reader_reads_pass_writes_forbidden() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let team_id = seed_mem(
        &state.lt,
        "team:x",
        "anchor-team-x reader 矩阵正文",
        MemoryStatus::Active,
    )
    .await;
    let (app, ids) = multi_router(state).await;

    // 读面全通（按 scope 精确判 + 跨库全局门）
    let reads: Vec<(&str, String)> = vec![
        ("GET", "/api/memories?scope=team:x".into()),
        ("GET", "/api/search?q=anchor&scope=team:x".into()),
        ("GET", "/api/index?scope=team:x".into()),
        ("GET", format!("/api/memories/{team_id}")),
        ("GET", format!("/api/memories/{team_id}/versions")),
        ("GET", "/api/stats".into()),
        ("GET", "/api/memories".into()), // 无 scope 列表：reader 全局门
        ("GET", "/api/search?q=anchor".into()), // 无 scope 检索：同上
    ];
    for (method, uri) in &reads {
        let resp = req(&app, method, uri, &auth(&ids.alice), "").await;
        assert_eq!(resp.status(), StatusCode::OK, "reader 应可读 {uri}");
    }

    // 写面 403（所需角色逐一落 forbidden 体）
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&ids.alice),
        r#"{"type":"semantic","body":"reader 越权写入","scope":"team:x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(
        body_string(resp)
            .await
            .contains("forbidden for scope team:x as writer"),
        "add 403 体应指明 scope 与所需角色"
    );

    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{team_id}"),
        &auth_json(&ids.alice),
        r#"{"title":"越权编辑"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &auth_json(&ids.alice),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(
        body_string(resp).await.contains("as admin"),
        "status 翻转 = admin"
    );

    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/rollback/1"),
        &auth_json(&ids.alice),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 归档行的恢复转移 = admin（与回滚同一道门）→ reader 403
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/restore"),
        &auth_json(&ids.alice),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // upsert-by-source（watch push 落点）→ writer 403
    let resp = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        &auth_json(&ids.alice),
        r#"{"source":"file:a.md","body":"越权 watch 推送","scope":"team:x","mtime":1}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // PATCH 改写 → writer 403（cookie 通道；UI 表单面已退役）
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{team_id}"),
        &cookie_json(&ids.alice),
        r#"{"title":"越权"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // reader 的 scope 外默认（personal:alice 本人 admin）：capture/embed
    // 系统级写以 personal:<user> 判 → owner 默认 admin 即通（裁定见 README）
    let resp = req(
        &app,
        "POST",
        "/api/capture",
        &auth_json(&ids.alice),
        r#"{"kind":"note","payload":{"k":"v"}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // 无 scope 落点裁定（M9-T3）：有身份 → 本人 personal:<user>——reader
    // 免配 --scope 即可写自己的库 / 看自己的索引（非 team:x，不受降权行影响）
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&ids.alice),
        r#"{"type":"semantic","body":"reader 写自己的默认库"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let dto: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(dto["scope"], "personal:alice", "无 scope 落本人库");
    let resp = req(&app, "GET", "/api/index", &auth(&ids.alice), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "无 scope 索引 = 本人库视图");
}

// ---- 矩阵：writer（bob@team:x）写通、裁决 403 ----

#[tokio::test]
async fn matrix_writer_writes_pass_adjudication_forbidden() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let team_id = seed_mem(
        &state.lt,
        "team:x",
        "anchor-team-x writer 矩阵正文",
        MemoryStatus::Active,
    )
    .await;
    let (app, ids) = multi_router(state).await;

    // 写面通。add 无 scope → 按 R-M9-T3-a 落**本人 personal:bob**（owner
    // 默认 admin 判过——并非服务器缺省 team:x 回填；T3 评审 Minor 2 修正
    // 失实注释，并以 dto.scope 断言锁定实际落点）
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&ids.bob),
        r#"{"type":"semantic","body":"writer 合法写入（本人库）"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let dto: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        dto["scope"], "personal:bob",
        "无 scope 落本人库（R-M9-T3-a，非 default_scope=team:x 回填）"
    );

    // writer 对 team scope 的**正向 add**（显式 scope=team:x → 显式 writer
    // 行判过 → 201；T3 评审 Minor 2 补正面用例——此前正向覆盖仅由 PATCH
    // 200 间接承担）
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&ids.bob),
        r#"{"type":"semantic","body":"writer 显式 team 写入","scope":"team:x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let dto: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(dto["scope"], "team:x", "显式 scope 原样落库（判定同源）");

    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{team_id}"),
        &auth_json(&ids.bob),
        r#"{"title":"writer 合法编辑"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(last_actor(&app, &ids.bob, &team_id).await, "human:bob");

    let resp = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        &auth_json(&ids.bob),
        r#"{"source":"file:b.md","body":"writer 合法 watch 推送","mtime":1}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // embed 回填（系统级写，personal:bob writer 门）→ 通
    let resp = req(
        &app,
        "POST",
        "/api/admin/embed-backfill?batch=1",
        &auth_json(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // REST PATCH（cookie 通道）→ 200 + actor=human:bob（JSON 无 actor
    // 键，身份取会话——与旧 UI 表单同语义）
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{team_id}"),
        &cookie_json(&ids.bob),
        r#"{"title":"writer+cookie+编辑","body":"writer 通过 cookie 通道编辑的新正文"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(last_actor(&app, &ids.bob, &team_id).await, "human:bob");

    // 裁决面 403
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &auth_json(&ids.bob),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/rollback/1"),
        &auth_json(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/restore"),
        &auth_json(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    // ACL 管理面非超管 403（T2 已落，矩阵复检一格）
    let resp = req(&app, "GET", "/api/acl", &auth(&ids.bob), "").await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    // 存量自检面（超管只读，门同 /api/audit）非超管 403（矩阵复检一格）
    let resp = req(&app, "GET", "/api/admin/integrity", &auth(&ids.bob), "").await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

// ---- 矩阵：admin（carol@team:x）全通 ----

#[tokio::test]
async fn matrix_admin_team_scope_full_power() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let team_id = seed_mem(
        &state.lt,
        "team:x",
        "anchor-team-x admin 矩阵正文",
        MemoryStatus::Pending,
    )
    .await;
    let (app, ids) = multi_router(state).await;

    // 读 + 写 + 裁决 + 回滚全通
    assert_eq!(
        req(
            &app,
            "GET",
            &format!("/api/memories/{team_id}"),
            &auth(&ids.carol),
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{team_id}"),
        &auth_json(&ids.carol),
        r#"{"title":"admin 合法编辑"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &auth_json(&ids.carol),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/rollback/1"),
        &auth_json(&ids.carol),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(last_actor(&app, &ids.carol, &team_id).await, "human:carol");
    // 归档行的恢复转移全通：先归档（回滚后回到待审）再恢复——actor 以 token 解析为准
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &auth_json(&ids.carol),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/restore"),
        &auth_json(&ids.carol),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        last_actor(&app, &ids.carol, &team_id).await,
        "human:carol",
        "恢复转移的 actor 以 token 解析为准"
    );

    // 本人 personal scope 默认 admin：写通
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&ids.carol),
        r#"{"type":"semantic","body":"carol 个人库写入","scope":"personal:carol"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
}

// ---- M48：成员默认子树继承 + private 收紧（spec §2.1 五层序执行面） ----

/// M48 成员继承矩阵：reader/writer/admin ×（根，三段子树）× private/internal。
/// 造数：team:eng 成员 carol=writer；team:eng 根与三段子树 team:eng:lingtai
/// 记忆各一条；personal:alice:proj 对照一条；team:eng 设 private（档位收紧
/// ——成员通道在第 3 层、档位只兜第 5 层，成员不受影响）。
/// 断言：carol 对根与子树 role=Writer（读通/写通，admin 面 403 锁精确
/// 档位）；carol 跨库列表/检索可见命中成员通道（他人 personal 不外溢）；
/// 非成员 dave 对 private 后的 team:eng 子树 role=None（403）+ 跨库不可见；
/// 超管旁路恒通。
#[tokio::test]
async fn matrix_m48_member_subtree_inheritance() {
    let dir = DataDir::new();
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：成员行 + 档位行（DAO 直落——serve 写入面校验属后续任务管辖）
    lt.store
        .upsert_team_member("team:eng", "carol", Role::Writer)
        .await
        .unwrap();
    lt.store
        .upsert_scope_meta("team:eng", Visibility::Private, None, None)
        .await
        .unwrap();
    let root_id = seed_mem(
        &lt,
        "team:eng",
        "丁锚成员继承根正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;
    let sub_id = seed_mem(
        &lt,
        "team:eng:lingtai",
        "丁锚成员继承子树正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;
    let proj_id = seed_mem(
        &lt,
        "personal:alice:proj",
        "丁锚他人项目对照正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;

    // 建号（生产链路）：carol=成员 / dave=非成员
    let carol = create_user_via_api(&app, BOOTSTRAP, "carol", false).await;
    let dave = create_user_via_api(&app, BOOTSTRAP, "dave", false).await;

    // carol（成员通道第 3 层）：根与三段子树均 Writer——读通（≥Reader）
    for scope in ["team:eng", "team:eng:lingtai"] {
        let resp = req(
            &app,
            "GET",
            &format!("/api/memories?scope={scope}"),
            &auth(&carol),
            "",
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "成员对 {scope} 读通（子树继承）"
        );
    }
    // 写通（≥Writer）——根与三段子树各一笔
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&carol),
        r#"{"type":"semantic","body":"成员根写入正文，内容互异以稳定词法","scope":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "成员对根 Writer 写通");
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&carol),
        r#"{"type":"semantic","body":"成员子树写入正文，内容互异以稳定词法","scope":"team:eng:lingtai"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "成员对三段子树 Writer 写通（继承）"
    );
    // admin 面 403 → role 恰为 Writer（非 Admin）
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{sub_id}/status"),
        &auth_json(&carol),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(
        body_string(resp).await.contains("as admin"),
        "成员档位 admin 面 403（role 恰 Writer）"
    );

    // carol 跨库列表/检索（scope_view 命中成员通道）：根与子树可见，
    // 他人 personal 不因成员身份外溢（层序对照：成员通道救不了 personal）
    let resp = req(&app, "GET", "/api/memories?limit=100", &auth(&carol), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(body.contains(&root_id), "成员根条目跨库可见：{root_id}");
    assert!(
        body.contains(&sub_id),
        "成员子树条目跨库可见（成员通道）：{sub_id}"
    );
    assert!(
        !body.contains(&proj_id),
        "他人 personal 条目不因成员身份可见"
    );
    let resp = req(&app, "GET", "/api/search?q=丁锚", &auth(&carol), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let hits: Vec<String> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap().to_string())
        .collect();
    assert!(
        hits.contains(&root_id) && hits.contains(&sub_id),
        "成员根/子树检索可见（成员通道）：{hits:?}"
    );
    assert!(!hits.contains(&proj_id), "他人 personal 条目检索不浮现");

    // dave（非成员）：private 收紧第 5 层 → role=None——根与子树同收紧
    // （子树两段根 = team:eng）
    for scope in ["team:eng", "team:eng:lingtai"] {
        let resp = req(
            &app,
            "GET",
            &format!("/api/memories?scope={scope}"),
            &auth(&dave),
            "",
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "private 后 {scope} 对非成员 403"
        );
        assert!(
            body_string(resp)
                .await
                .contains(&format!("forbidden for scope {scope} as reader")),
            "role=None 落 forbidden 体（{scope}）"
        );
    }
    // 单条读同门
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{root_id}"),
        &auth(&dave),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    // 跨库列表/检索不可见（空集非 403——全局门照通）
    let resp = req(&app, "GET", "/api/memories?limit=100", &auth(&dave), "").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "跨库列表全局门通（空集非 403）"
    );
    let body = body_string(resp).await;
    assert!(!body.contains(&root_id), "private 根条目对非成员不可见");
    assert!(!body.contains(&sub_id), "private 子树条目对非成员不可见");
    let resp = req(&app, "GET", "/api/search?q=丁锚", &auth(&dave), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let hits: Vec<String> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !hits.contains(&root_id) && !hits.contains(&sub_id),
        "private 子树条目检索不浮现：{hits:?}"
    );

    // 超管旁路：private 根与子树恒通（恒 Admin）
    for scope in ["team:eng", "team:eng:lingtai"] {
        let resp = req(
            &app,
            "GET",
            &format!("/api/memories?scope={scope}"),
            &auth(BOOTSTRAP),
            "",
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "超管对 private {scope} 旁路恒通"
        );
    }
}

/// private 收紧 × 显式行开缝 × 超管旁路 × 无鉴权零漂移：project:x 两条
/// （px 主体 + px2 邻居）配 private 档位与显式行 (carol, reader)，team:open
/// 锚点作 internal 对照；非成员不见、开缝者恰 Reader、超管恒见。
#[tokio::test]
async fn matrix_m48_private_tightening_and_row_override() {
    let dir = DataDir::new();
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：档位行 + 显式行（行 > 档位——开缝）
    lt.store
        .upsert_scope_meta("project:x", Visibility::Private, None, None)
        .await
        .unwrap();
    lt.store
        .set_acl("project:x", "carol", Role::Reader)
        .await
        .unwrap();
    let px = seed_mem(
        &lt,
        "project:x",
        "戊锚档位收紧主体正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;
    let px2 = seed_mem(
        &lt,
        "project:x",
        "戊锚档位收紧邻居正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;
    let s = seed_mem(
        &lt,
        "team:open",
        "戊锚开放锚点正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;

    let carol = create_user_via_api(&app, BOOTSTRAP, "carol", false).await;
    let dave = create_user_via_api(&app, BOOTSTRAP, "dave", false).await;

    // 非成员 dave：跨库列表/检索均不见（空集非 403）；internal 根对照可见
    let resp = req(&app, "GET", "/api/memories?limit=100", &auth(&dave), "").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "跨库列表全局门通（空集非 403）"
    );
    let body = body_string(resp).await;
    assert!(!body.contains(&px), "private project:x 主体对非成员不可见");
    assert!(!body.contains(&px2), "private project:x 邻居对非成员不可见");
    assert!(body.contains(&s), "internal 根 team:open 对照可见");
    let resp = req(&app, "GET", "/api/search?q=戊锚", &auth(&dave), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let hits: Vec<String> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !hits.contains(&px) && !hits.contains(&px2),
        "private 条目检索不浮现：{hits:?}"
    );
    assert!(hits.contains(&s), "internal 根检索对照可见");
    // scope 级：project:x 对非成员 403（private → None）
    let resp = req(
        &app,
        "GET",
        "/api/memories?scope=project:x",
        &auth(&dave),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(
        body_string(resp)
            .await
            .contains("forbidden for scope project:x as reader"),
        "role=None 落 forbidden 体"
    );

    // carol 显式行开缝：scope 读通 + 单条读通；写 403 as writer（role 恰 Reader）
    let resp = req(
        &app,
        "GET",
        "/api/memories?scope=project:x",
        &auth(&carol),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "显式行开缝：reader 门通");
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{px}"),
        &auth(&carol),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&carol),
        r#"{"type":"semantic","body":"越权写入正文，内容互异以稳定词法","scope":"project:x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(
        body_string(resp)
            .await
            .contains("forbidden for scope project:x as writer"),
        "显式行 reader：写面 403"
    );
    // 跨库列表：开缝可见
    let resp = req(&app, "GET", "/api/memories?limit=100", &auth(&carol), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(
        body.contains(&px) && body.contains(&px2),
        "显式行开缝跨库可见"
    );

    // 超管旁路：恒可见恒 Admin（scope 读通 + writer 面 PATCH 通）
    let resp = req(
        &app,
        "GET",
        "/api/memories?scope=project:x",
        &auth(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "超管 private 旁路");
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{px}"),
        &auth_json(BOOTSTRAP),
        r#"{"title":"超管接管标题"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "超管恒 Admin（writer 面通）");

    // 无鉴权态全可见（零漂移）：同一数据面挂无鉴权 router（视图不构造）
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
    let app2 = build_router(state);
    let resp = req(&app2, "GET", "/api/memories?limit=100", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(
        body.contains(&px) && body.contains(&px2) && body.contains(&s),
        "无鉴权态全可见（现状零漂移）"
    );
}

// ---- 默认策略：无 ACL 行（eve）team=reader；personal 私有跨用户 403 ----

#[tokio::test]
async fn personal_scope_private_and_team_default_reader() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let alice_id = seed_mem(
        &state.lt,
        "personal:alice",
        "alice 私有库正文 anchor-personal",
        MemoryStatus::Active,
    )
    .await;
    let (app, ids) = multi_router(state).await;

    // bob（writer@team:x，对 personal:alice 无行）→ 默认 None：读/写/列表/索引全 403
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{alice_id}"),
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(
        body_string(resp)
            .await
            .contains("forbidden for scope personal:alice as reader"),
        "单条读按 scope 精确判"
    );
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{alice_id}/versions"),
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{alice_id}"),
        &auth_json(&ids.bob),
        r#"{"title":"窃取编辑"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "GET",
        "/api/memories?scope=personal:alice",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "GET",
        "/api/index?scope=personal:alice",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{alice_id}"),
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "他人 personal 单读 403"
    );

    // 本人 alice（reader@team:x 行不影响 personal:alice 默认 owner admin）→ 通
    assert_eq!(
        req(
            &app,
            "GET",
            &format!("/api/memories/{alice_id}"),
            &auth(&ids.alice),
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 超管 root 旁路 → 通
    assert_eq!(
        req(
            &app,
            "GET",
            &format!("/api/memories/{alice_id}"),
            &auth(&ids.root),
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );

    // eve（无任何行）team:x → 默认 reader：读通写 403；跨库全局门通
    assert_eq!(
        req(
            &app,
            "GET",
            "/api/memories?scope=team:x",
            &auth(&ids.eve),
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        req(&app, "GET", "/api/memories", &auth(&ids.eve), "")
            .await
            .status(),
        StatusCode::OK,
        "无 scope 参数列表 = reader 全局门（已认证即通）"
    );
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &auth_json(&ids.eve),
        r#"{"type":"semantic","body":"eve 默认策略下越权写入","scope":"team:x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

// ---- upsert 跨库搬移守卫：目标 scope 有 writer 也不得动他库条目 ----

#[tokio::test]
async fn upsert_cannot_cross_move_foreign_scope_memory() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    // alice 私有库一条带 source 的记忆
    let m = state
        .lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:alice".into(),
            title: None,
            body: "alice 原始正文".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["file:steal.md".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let (app, ids) = multi_router(state).await;

    // bob（writer@team:x）以同 source 推送并试图把 scope 改成 team:x：
    // 目标 scope 判过、旧 scope（personal:alice）无 writer → 403
    let resp = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        &auth_json(&ids.bob),
        r#"{"source":"file:steal.md","body":"篡改后的正文","scope":"team:x","mtime":9999999999}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    // 条目原样（未被搬移/改写）
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{}", m.id),
        &auth(&ids.root),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v["scope"], "personal:alice");
    assert_eq!(v["body"], "alice 原始正文");

    // 超管（全 scope admin）同请求 → 通（搬移合法发生）
    let resp = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        &auth_json(&ids.root),
        r#"{"source":"file:steal.md","body":"管理员接管后的正文","scope":"team:x","mtime":9999999999}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{}", m.id),
        &auth(&ids.root),
        "",
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v["scope"], "team:x");
}

// ---- actor 贯穿（R-M9-5）：头/表单被忽略；无鉴权模式照旧 ----

#[tokio::test]
async fn actor_identity_wins_and_header_ignored_in_multi_user_mode() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let team_id = seed_mem(
        &state.lt,
        "team:x",
        "anchor-team-x actor 审计正文",
        MemoryStatus::Active,
    )
    .await;
    let lt = Arc::clone(&state.lt);
    let (app, ids) = multi_router(state).await;

    // 多用户模式：x-lingtai-actor 头被忽略（防伪造），versions 记 token 身份
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{team_id}"),
        &[
            ("authorization", format!("Bearer {}", ids.bob)),
            ("content-type", "application/json".to_string()),
            ("x-lingtai-actor", "human:mallory".to_string()),
        ],
        r#"{"title":"bob 编辑"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        last_actor(&app, &ids.bob, &team_id).await,
        "human:bob",
        "有身份模式 actor 以 token 解析为准"
    );

    // capture 事件 actor 同口径（events 记 human:bob）——底账只读直查
    let resp = req(
        &app,
        "POST",
        "/api/capture",
        &auth_json(&ids.bob),
        r#"{"kind":"t3-actor-note","payload":{"n":1}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let events = lt.store.list_recent_events(5).await.unwrap();
    assert!(
        events
            .iter()
            .any(|(_id, kind, actor, _at)| kind == "t3-actor-note" && actor == "human:bob"),
        "capture 事件 actor 应记 human:bob（得 {:?}）",
        events
            .iter()
            .map(|(_, k, a, _)| (k.as_str(), a.as_str()))
            .collect::<Vec<_>>()
    );
}

/// 采集面保留服务端自有的事件域对每种身份一致：普通用户与超管各发一个
/// 保留域 kind 都是 400、不落行（判的是 kind 的属主，不是请求者的权限）。
#[tokio::test]
async fn capture_reserved_domain_rejected_for_writer_and_admin() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let lt = Arc::clone(&state.lt);
    let (app, ids) = multi_router(state).await;
    let recent = lt.store.list_recent_events(500).await.unwrap().len();

    for tok in [&ids.bob, &ids.root] {
        let resp = req(
            &app,
            "POST",
            "/api/capture",
            &auth_json(tok),
            r#"{"kind":"memories.rolled_back","payload":{"memory_id":"01PROBE"}}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "保留域 kind 应被拒");
        let text = body_string(resp).await;
        assert!(
            text.contains("reserved event domain (memories)"),
            "得 {text:?}"
        );
    }
    assert_eq!(
        lt.store.list_recent_events(500).await.unwrap().len(),
        recent,
        "保留域的 kind 零写入"
    );
    assert!(
        lt.store
            .list_events_by_kind("memories.rolled_back", 5)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn actor_header_still_effective_in_no_auth_mode() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("无鉴权 actor 兼容".into()),
            body: "无鉴权模式 x-lingtai-actor 兼容正文".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["file:noauth.md".into()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    let app = build_router(AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });

    // 带头 → 头生效；无头 → 既有缺省 human:anonymous；upsert → watch；
    // capture 事件 → agent（M8 前行为逐项保持）
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{}", m.id),
        &[
            ("content-type", "application/json".to_string()),
            ("x-lingtai-actor", "human:hdr".to_string()),
        ],
        r#"{"title":"带头编辑"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{}/versions", m.id),
        &[],
        "",
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        v.as_array().unwrap().last().unwrap()["actor"],
        "human:hdr",
        "无鉴权模式 x-lingtai-actor 头仍生效"
    );

    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{}", m.id),
        &[("content-type", "application/json".to_string())],
        r#"{"title":"无头编辑"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{}/versions", m.id),
        &[],
        "",
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        v.as_array().unwrap().last().unwrap()["actor"],
        "human:anonymous"
    );

    let resp = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        &[("content-type", "application/json".to_string())],
        r#"{"source":"file:noauth.md","body":"无鉴权 watch 推送（更新路径）","scope":"personal:hjx","mtime":9999999999}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let up: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        up["created"], false,
        "应走 update 分支（source 已挂在 m 上）"
    );
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{}/versions", m.id),
        &[],
        "",
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        v.as_array().unwrap().last().unwrap()["actor"],
        "watch",
        "无鉴权模式 upsert actor 固定 watch 保持"
    );

    let resp = req(
        &app,
        "POST",
        "/api/capture",
        &[("content-type", "application/json".to_string())],
        r#"{"kind":"t3-noauth-note","payload":{}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// ---- 兼容铁则：单 token 模式恒超管全通 ----

#[tokio::test]
async fn single_token_mode_super_admin_passes_all() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let team_id = seed_mem(
        &state.lt,
        "team:x",
        "anchor-team-x 单 token 兼容正文",
        MemoryStatus::Pending,
    )
    .await;
    let app = build_router_with_auth(state, Some("tok-m8".into()));
    let hdrs = auth_json("tok-m8");

    assert_eq!(
        req(
            &app,
            "GET",
            "/api/memories?scope=team:x",
            &auth("tok-m8"),
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &hdrs,
        r#"{"type":"semantic","body":"单 token 写入","scope":"team:x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &hdrs,
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/rollback/1"),
        &hdrs,
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        last_actor(&app, "tok-m8", &team_id).await,
        "human:default",
        "单 token 身份 = default 超管（R-M9-5 有身份模式）"
    );
    // 归档行的恢复转移同通（先归档再恢复）；有身份模式忽略 x-lingtai-actor 头
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &hdrs,
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/restore"),
        &hdrs,
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        last_actor(&app, "tok-m8", &team_id).await,
        "human:default",
        "恢复转移的 actor 同样以 token 解析为准"
    );
}

// ---- 404 语义保持：缺 id 仍 404 / versions 仍 200 []（不被 403 吞） ----

#[tokio::test]
async fn missing_memory_keeps_404_and_empty_versions() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let (app, ids) = multi_router(state).await;
    let missing = "01ABCDEFGHJKMNPQRSTVWXYZ01";

    assert_eq!(
        req(
            &app,
            "GET",
            &format!("/api/memories/{missing}"),
            &auth(&ids.bob),
            ""
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories/{missing}/versions"),
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_string(resp).await, "[]");
}

// ---- 直挂 /mcp 普通用户可用、按角色访问 ----

/// streamable-http initialize 的协议形状请求体（与 accept-m8/auth.rs 同形）。
const MCP_INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;

/// 多用户模式：直挂 `/mcp` 普通用户 initialize 照常 200 建会话（「非超管
/// 一律 403」的旧门已退役：工具层按角色授权——lingtai-mcp 的 scope 入口与
/// 目标行判定，角色与 REST 面同一套——直连不再需要超管身份；原门的存在
/// 理由——rmcp 会话层不逐请求携带身份、scope 客户端声明可越权——已被
/// 身份贯穿根除）；
/// superadmin 照旧 200；坏 token 仍 401（token 门在最外层，先于一切身份语义）。
#[tokio::test]
async fn mcp_direct_mount_allows_non_super_in_multi_user_mode() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let (app, ids) = multi_router(state).await;

    let mcp_headers = |tok: &str| {
        vec![
            ("authorization", format!("Bearer {tok}")),
            ("content-type", "application/json".to_string()),
            ("accept", "application/json, text/event-stream".to_string()),
        ]
    };

    // bob（普通 token）initialize → 200（旧门已退役——按角色访问的可用）
    let resp = req(&app, "POST", "/mcp", &mcp_headers(&ids.bob), MCP_INIT).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "多用户模式非超管直挂 /mcp 应可用（工具层按角色授权护持）"
    );

    // root（超管）initialize → 200（会话可建）
    let resp = req(&app, "POST", "/mcp", &mcp_headers(&ids.root), MCP_INIT).await;
    assert_eq!(resp.status(), StatusCode::OK, "超管直挂 /mcp 照旧通");

    // 坏 token → 401（token 门仍在最外层）
    let resp = req(&app, "POST", "/mcp", &mcp_headers("tok-unknown"), MCP_INIT).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

/// 单 token 模式：恒超管 "default"——直挂 /mcp initialize 照旧 200
/// （兼容铁则：单 token 部署不受硬化影响，行为零漂移）。
#[tokio::test]
async fn mcp_direct_mount_single_token_mode_unchanged() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let app = build_router_with_auth(state, Some("tok-m8".into()));

    let resp = req(
        &app,
        "POST",
        "/mcp",
        &[
            ("authorization", "Bearer tok-m8".to_string()),
            ("content-type", "application/json".to_string()),
            ("accept", "application/json, text/event-stream".to_string()),
        ],
        MCP_INIT,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "单 token 恒超管，直挂照旧通");
}

// ---- M10-TA1/TA2：跨库行级过滤（列表 SQL 谓词 / 检索融合后内存谓词） ----

/// 跨库可见性语料：alice 私有×2（其一显式分享 bob reader）、bob 本人×1、
/// carol 私有×1、team:x×1、team:ops×1——全部含检索锚点「甲锚」。
async fn seed_visibility(state: &AppState) -> Vec<(String, String)> {
    let mut seeded = Vec::new();
    for (i, scope) in [
        "personal:alice",
        "personal:alice",
        "personal:bob",
        "personal:carol",
        "team:x",
        "team:ops",
    ]
    .into_iter()
    .enumerate()
    {
        let m = state
            .lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: Some(format!("甲锚跨库过滤条目{i:02}")),
                body: format!("甲锚跨库过滤正文编号{i:02}，内容互异"),
                confidence: 0.8,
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
        seeded.push((m.id, scope.to_string()));
    }
    state
        .lt
        .store
        .set_acl("personal:alice", "bob", Role::Reader)
        .await
        .unwrap();
    seeded
}

/// 列表端点：无 scope 跨库列表按行级可见谓词过滤（R-M10-1：SQL 下推、
/// 分页窗口在过滤后行集上取）；显式 ACL 行覆盖 personal 默认（alice 分享
/// bob 的行可见、carol 私有不可见）；超管与无鉴权全可见（零漂移）。
#[tokio::test]
async fn m10_cross_library_list_row_filtered() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let seeded = seed_visibility(&state).await;
    let id_of = |scope: &str| -> Vec<String> {
        seeded
            .iter()
            .filter(|(_, s)| s == scope)
            .map(|(id, _)| id.clone())
            .collect()
    };
    let (app, ids) = multi_router(state.clone()).await;

    // bob：可见 = alice×2（显式行）+ 本人 + team×2 = 5；carol 不可见
    let resp = req(&app, "GET", "/api/memories?limit=100", &auth(&ids.bob), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let got: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(got.len(), 5, "bob 可见行数（carol 过滤）：{got:?}");
    for scope in ["personal:alice", "personal:bob", "team:x", "team:ops"] {
        for id in id_of(scope) {
            assert!(got.contains(&id), "bob 应见 {scope} 的 {id}");
        }
    }
    for id in id_of("personal:carol") {
        assert!(!got.contains(&id), "carol 私有对 bob 不可见");
        // 全文不外泄（body 不在响应里出现）
        assert!(!body.contains(&id));
    }

    // 分页精确：limit=2 的连续窗口拼回全量（窗口在过滤后行集上取）
    let mut paged: Vec<String> = Vec::new();
    for off in [0, 2, 4, 6] {
        let resp = req(
            &app,
            "GET",
            &format!("/api/memories?limit=2&offset={off}"),
            &auth(&ids.bob),
            "",
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        paged.extend(
            v.as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_str().unwrap().to_string()),
        );
    }
    assert_eq!(paged.len(), 5);
    let mut got_sorted = got.clone();
    let mut paged_sorted = paged.clone();
    got_sorted.sort();
    paged_sorted.sort();
    assert_eq!(got_sorted, paged_sorted, "分页 = 过滤后行集的连续切片");

    // alice 视角：bob 的 personal 不可见（可见 = 本人×2 + team×2 = 4）
    let resp = req(
        &app,
        "GET",
        "/api/memories?limit=100",
        &auth(&ids.alice),
        "",
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let got: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(got.len(), 4, "alice 可见行数");
    for id in id_of("personal:bob") {
        assert!(!got.contains(&id), "bob 的 personal 对 alice 不可见");
    }

    // 超管 root：全量 6 行（谓词=全可见）
    let resp = req(&app, "GET", "/api/memories?limit=100", &auth(&ids.root), "").await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 6, "超管全可见");

    // 无鉴权（关态）：全量 6 行（现状零漂移）
    let dir2 = DataDir::new();
    let state2 = seeded_state(dir2.path()).await;
    let seeded2 = seed_visibility(&state2).await;
    let app2 = build_router(state2);
    let resp = req(&app2, "GET", "/api/memories?limit=100", &[], "").await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(
        v.as_array().unwrap().len(),
        seeded2.len(),
        "无鉴权全可见（现状零漂移）"
    );

    // UI 审核队列同口径（M10-TA1）：造 pending 后 bob 只见自己可见的
    //（复用同一 state——把 carol 的一条置 pending）
    let carol_id = id_of("personal:carol")[0].clone();
    state
        .lt
        .set_status(&carol_id, MemoryStatus::Pending, "test", "m10", None)
        .await
        .unwrap();
    let bob_own = state
        .lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:bob".into(),
            title: Some("甲锚 bob 待审".into()),
            body: "甲锚 bob 待审正文".into(),
            confidence: 0.8,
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
        .unwrap()
        .id;
    // 待审队列可见性（REST 列表口径——旧 /review 队列页已退役）：
    // 本人 pending 在列、他人 pending 不可见
    let resp = req(
        &app,
        "GET",
        "/api/memories?status=pending",
        &cookie_form(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains(&bob_own), "列表应含 bob 本人 pending");
    assert!(
        !page.contains(&carol_id),
        "列表不得泄露 carol 的 pending 条目"
    );
}

/// 检索端点：无 scope 跨库检索按同一可见谓词过滤（R-M10-1：融合后内存
/// 版，与列表 SQL 版语义一致）；带 scope= 的 403 面照旧；超管/无鉴权
/// 零漂移；UI `/` 搜索同口径。
#[tokio::test]
async fn m10_cross_library_search_row_filtered() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let seeded = seed_visibility(&state).await;
    let id_of = |scope: &str| -> Vec<String> {
        seeded
            .iter()
            .filter(|(_, s)| s == scope)
            .map(|(id, _)| id.clone())
            .collect()
    };
    let (app, ids) = multi_router(state).await;

    // bob：命中 = 可见行集（carol 不可见，alice 的两条经显式行可见）
    let resp = req(&app, "GET", "/api/search?q=甲锚", &auth(&ids.bob), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let got: Vec<String> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(got.len(), 5, "bob 检索命中 = 可见行集：{got:?}");
    for id in id_of("personal:carol") {
        assert!(!got.contains(&id), "carol 私有不得经检索浮现");
    }

    // 带 scope= 的精确 403 面照旧（M9 矩阵不动）
    let resp = req(
        &app,
        "GET",
        "/api/search?q=甲锚&scope=personal:carol",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 超管：全量命中
    let resp = req(&app, "GET", "/api/search?q=甲锚", &auth(&ids.root), "").await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v["hits"].as_array().unwrap().len(), 6, "超管全可见");

    // 搜索（cookie 通道，静态前端 /app/search 同门面）同口径：bob 只见
    // 本人可见命中，不泄露 carol（行级谓词 SQL 下推）
    let resp = req(
        &app,
        "GET",
        "/api/search?q=甲锚",
        &cookie_form(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let bodies: Vec<&str> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["body"].as_str())
        .collect();
    assert!(
        bodies.iter().all(|b| b.contains("甲锚跨库过滤正文")) && !bodies.is_empty(),
        "搜索应回显 bob 可见命中（body 命中面）：{bodies:?}"
    );
    assert!(
        !bodies.iter().any(|b| b.contains("carol")),
        "搜索不得泄露 carol 条目：{bodies:?}"
    );
}

// ---- M11（R-M11-2）：scope 尾星前缀——REST reader 门的专属面 ----

/// B 批④：`personal:alice*` 的 reader 门按**星剥离后的基 scope**
/// （personal:alice）判：bob 对该 scope 无 ACL 行 → 403——即使行级
/// 谓词本可放行更深层显式授权行（`personal:alice:deep` 有 bob reader
/// 行），门与谓词两层中取严（M11 前缀语义：前缀只扩候选集，门口径
/// 不放松）。对照：alice 本人前缀检索 200 命中子树。
#[tokio::test]
async fn m11_prefix_search_gate_personal_star_403_without_base_row() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    // 语料：personal:alice 两条 + personal:alice:deep 一条（深层显式授权
    // bob reader——行级谓词可放行）+ bob 本人一条（对照）
    let mut alice_ids = Vec::new();
    for (i, scope) in [
        "personal:alice",
        "personal:alice",
        "personal:alice:deep",
        "personal:bob",
    ]
    .into_iter()
    .enumerate()
    {
        let m = state
            .lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: Some(format!("乙锚前缀门条目{i:02}")),
                body: format!("乙锚前缀门正文编号{i:02}，内容互异"),
                confidence: 0.8,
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
        if scope.starts_with("personal:alice") {
            alice_ids.push(m.id);
        }
    }
    // 深层显式授权行（bob reader @ personal:alice:deep）；基 scope
    // personal:alice 无行
    state
        .lt
        .store
        .set_acl("personal:alice:deep", "bob", Role::Reader)
        .await
        .unwrap();
    let (app, ids) = multi_router(state).await;

    // bob：`personal:alice*` → 403（基 scope 无行；深层授权行救不了门口径）
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E4%B9%99%E9%94%9A&scope=personal%3Aalice%2A",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "前缀检索的门按星剥离后基 scope 判：bob 无行应 403"
    );
    // 列表端点同门口径
    let resp = req(
        &app,
        "GET",
        "/api/memories?scope=personal%3Aalice%2A",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "列表同门 403");

    // 无星精确对照：personal:alice 同样 403（非前缀引入的回归）
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E4%B9%99%E9%94%9A&scope=personal%3Aalice",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // alice 本人：前缀门 200（owner）；命中 = personal:alice 精确两条 +
    // personal:alice:deep 一条——M32: 项目打标（spec §A1-2）后三段子 scope
    // personal:<owner>:<project> 归首段 owner 判主，deep 子 scope 是 alice
    // 本人子树 → 行级谓词放行（改前按整段等值滤除是退化语义）
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E4%B9%99%E9%94%9A&scope=personal%3Aalice%2A",
        &auth(&ids.alice),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let got: Vec<String> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap().to_string())
        .collect();
    let alice_exact: Vec<&String> = alice_ids.iter().take(2).collect();
    assert_eq!(
        got.len(),
        3,
        "owner 前缀命中（深层段为首段 owner 子树，谓词放行）：{got:?}"
    );
    for id in &alice_exact {
        assert!(got.contains(id), "alice 本人条目 {id} 应命中");
    }
    assert!(
        got.contains(&alice_ids[2]),
        "personal:alice:deep 是 alice 首段子树，应命中（M32 三段判主）"
    );

    // bob 自己的前缀照常 200（本人 personal 库 owner）
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E4%B9%99%E9%94%9A&scope=personal%3Abob%2A",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
}

// ---- M13（spec §12.9-1）：since/until 时间区间——行级 ACL 正交组合 ----

/// 跨库列表（无 scope）+ since：时间谓词与行级可见谓词 AND——按插入序
/// 播 personal:alice → team:x → personal:bob 三行（created_at 严格递增），
/// since 取全行最早值（区间=全集）后各身份命中集纯由行级谓词决定：
/// bob 见 {team:x, personal:bob}（alice 私库不可见）；alice 见
/// {personal:alice, team:x}（bob 私库不可见）；eve（无行）只见非
/// personal；root 超管旁路全见。
#[tokio::test]
async fn m13_time_filter_ands_with_row_level_acl() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let mut marks: Vec<(&str, String)> = Vec::new();
    for (tag, scope) in [
        ("a", "personal:alice"),
        ("b", "team:x"),
        ("c", "personal:bob"),
    ] {
        let m = state
            .lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: Some("丙锚时间条目".into()),
                body: format!("丙锚时间正文{tag}，内容互异以稳定词法"),
                confidence: 0.8,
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
        marks.push((tag, m.id));
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    // since 取 a 的 created_at（闭下界 = 全集）——URL 编码（: 与 + 需转义）
    let all = state
        .lt
        .store
        .list_memories(None, None, None, None, None, 10, 0)
        .await
        .unwrap();
    let since = urlencode_rfc3339(&all.iter().find(|m| m.id == marks[0].1).unwrap().created_at);
    let (app, ids) = multi_router(state).await;

    let tag_of = |id: &str| marks.iter().find(|(_, i)| i == id).unwrap().0;

    // 时间全集（since = a 的 created_at，闭下界恰好含 a）∩ 各身份行级可见
    for (tok, expect, why) in [
        (&ids.bob, vec!["b", "c"], "bob：时间 ∩ 行级 ACL"),
        (&ids.alice, vec!["a", "b"], "alice：时间 ∩ 行级 ACL"),
        (&ids.eve, vec!["b"], "eve：默认策略下只见非 personal"),
    ] {
        let resp = req(
            &app,
            "GET",
            &format!("/api/memories?since={since}"),
            &auth(tok),
            "",
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        let mut tags: Vec<&str> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|m| tag_of(m["id"].as_str().unwrap()))
            .collect();
        tags.sort_unstable();
        assert_eq!(tags, expect, "{why}（{tok}）");
    }

    // root 超管旁路：全见
    let resp = req(
        &app,
        "GET",
        &format!("/api/memories?since={since}"),
        &auth(&ids.root),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 3, "root 超管全见");

    // since 收口到 b（team:x 的 created_at）：a 界外剔除（三身份同）；
    // c 晚于 b 在界内，但对 alice/eve 不可见——bob 剩 {b,c}、alice/eve 剩 {b}
    let since_b = urlencode_rfc3339(&all.iter().find(|m| m.id == marks[1].1).unwrap().created_at);
    for (tok, expect) in [
        (&ids.bob, vec!["b", "c"]),
        (&ids.alice, vec!["b"]),
        (&ids.eve, vec!["b"]),
    ] {
        let resp = req(
            &app,
            "GET",
            &format!("/api/memories?since={since_b}"),
            &auth(tok),
            "",
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        let mut tags: Vec<&str> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|m| tag_of(m["id"].as_str().unwrap()))
            .collect();
        tags.sort_unstable();
        assert_eq!(tags, expect, "{tok}：since 收口后只剩界内可见行");
    }
}

/// RFC3339 串的查询串百分号编码（`:`/`+`/`Z` 等保留字转义）。
fn urlencode_rfc3339(s: &str) -> String {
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

// ---- M96（T7 fix1，F-1 回归）：/api/due 行级可见视图与 scope 过滤两层正交 ----

/// F-1 泄露窗口锁定：bob 对基 scope `personal:alice` 仅有 **ACL 精确行**
/// （无成员关系——成员通道覆盖子树不触发）+ **前缀段查询**
/// `?scope=personal:alice*`——reader 门按星剥离后基 scope 判放行，但
/// 子树行（`personal:alice:proj`）不可见（`is_visible` 的 ACL 通道是
/// 精确行匹配，不随前缀扩子树）→ `/api/due` 的行级视图须**无条件叠加**
/// 滤除子树行（读数对齐 `/api/memories` 同查询的 SQL 视图谓词）；子树
/// 行 body 全文不得回显。合法路径零影响：alice 本人（owner）前缀查询
/// 全子树可见。
#[tokio::test]
async fn m96_due_prefix_scope_row_view_filters_subtree_rows() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    // 语料：挂账 active 行 fire 成 due 态（trigger_at 过去 + 相对墙钟的
    // fired_at——fired_at 升序确定：基 scope 行先触发）
    let ts = |m: i64| {
        (chrono::Utc::now() + chrono::Duration::minutes(m))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    };
    let mk_due = |scope: &str, body: &str| NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: Some("到期目录行级视图条目".into()),
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: Some("2020-01-01T00:00:00Z".into()),
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let base = state
        .lt
        .add(mk_due(
            "personal:alice",
            "基 scope 行正文（bob 经 ACL 精确行可见）",
        ))
        .await
        .unwrap();
    let sub = state
        .lt
        .add(mk_due(
            "personal:alice:proj",
            "子树行正文（ACL 精确行不授子树——不得回显）",
        ))
        .await
        .unwrap();
    for (id, at) in [(&base.id, ts(-120)), (&sub.id, ts(-30))] {
        state
            .lt
            .store
            .fire_due_triggers(std::slice::from_ref(id), &at)
            .await
            .unwrap();
    }
    // bob 的 ACL 精确行：只授根 personal:alice（基 scope reader 门放行；
    // 子树 personal:alice:proj 无行）
    state
        .lt
        .store
        .set_acl("personal:alice", "bob", Role::Reader)
        .await
        .unwrap();
    let (app, ids) = multi_router(state).await;

    // bob 前缀查询：门过（基 scope 有行）+ 行级视图滤子树——恰基 scope 行
    let resp = req(
        &app,
        "GET",
        "/api/due?scope=personal%3Aalice%2A",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "前缀门按基 scope 放行");
    let text = body_string(resp).await;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let got: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        got,
        vec![base.id.clone()],
        "恰基 scope 行（升序首行）：{got:?}"
    );
    assert!(
        !text.contains("子树行正文"),
        "子树行 body 全文不得回显（F-1 泄露面）：{text}"
    );

    // 读数对齐 /api/memories 同查询（SQL 视图谓词的既有读数——两层正交）
    let resp = req(
        &app,
        "GET",
        "/api/memories?scope=personal%3Aalice%2A&limit=100",
        &auth(&ids.bob),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let got_mem: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        got_mem,
        vec![base.id.clone()],
        "/api/due 与 /api/memories 同查询读数对齐"
    );

    // alice 本人前缀（owner 子树全可见——合法路径零影响）：升序两行
    let resp = req(
        &app,
        "GET",
        "/api/due?scope=personal%3Aalice%2A",
        &auth(&ids.alice),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let got: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        got,
        vec![base.id.clone(), sub.id.clone()],
        "owner 前缀全子树可见（fired_at 升序）：{got:?}"
    );
}

// ---- 角色位随行下发：前端据此出 / 不出动作按钮，不复制角色判定 ----

/// 记忆 DTO 的 `viewer_role`（请求者对该行 scope 的有效角色）：成员 Writer 对 team 行
/// 的单条读与列表读同值 `writer`（列表逐行算、同一份 guard 快照）；兜底 Reader 与 ACL 行的
/// Reader 都是 `reader`（ACL 行先于成员默认）；本人的 personal 行与各超管态恒 `admin`。
#[tokio::test]
async fn viewer_role_is_projected_on_single_and_list_reads() {
    let dir = DataDir::new();
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);
    lt.store
        .upsert_team_member("team:eng", "carol", Role::Writer)
        .await
        .unwrap();
    let team_id = seed_mem(
        &lt,
        "team:eng",
        "角色位成员行正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;
    let own_id = seed_mem(
        &lt,
        "personal:carol",
        "角色位本人行正文，内容互异以稳定词法",
        MemoryStatus::Active,
    )
    .await;
    let carol = create_user_via_api(&app, BOOTSTRAP, "carol", false).await;
    let root = create_user_via_api(&app, BOOTSTRAP, "root", true).await;
    async fn get_json(app: &axum::Router, tok: &str, uri: &str) -> serde_json::Value {
        let resp = req(app, "GET", uri, &auth(tok), "").await;
        assert_eq!(resp.status(), StatusCode::OK, "GET {uri}");
        serde_json::from_str(&body_string(resp).await).unwrap()
    }

    // 成员 Writer：单条读 → writer；本人的 personal 行 → admin
    let v = get_json(&app, &carol, &format!("/api/memories/{team_id}")).await;
    assert_eq!(v["viewer_role"], "writer", "成员 Writer 对 team 行的单条读");
    let v = get_json(&app, &carol, &format!("/api/memories/{own_id}")).await;
    assert_eq!(v["viewer_role"], "admin", "本人的 personal 行 → admin");

    // 列表读逐行同值（带 scope 的列表——行全在 team:eng）
    let v = get_json(&app, &carol, "/api/memories?scope=team:eng").await;
    let rows = v.as_array().expect("列表应答是数组");
    assert!(!rows.is_empty(), "team:eng 列表非空（已直落一行）");
    assert!(
        rows.iter().all(|m| m["viewer_role"] == "writer"),
        "列表逐行同值：{rows:?}"
    );

    // 兜底 Reader（第 5 层：共享 scope 对任何已认证用户 reader）：非成员的 bob 对 team 行
    // 的单条读与列表行都是 reader（Role::as_str 的 reader 档）
    let bob = create_user_via_api(&app, BOOTSTRAP, "bob", false).await;
    let v = get_json(&app, &bob, &format!("/api/memories/{team_id}")).await;
    assert_eq!(v["viewer_role"], "reader", "兜底 Reader 对 team 行的单条读");
    let v = get_json(&app, &bob, "/api/memories?scope=team:eng").await;
    let rows = v.as_array().expect("列表应答是数组");
    assert!(!rows.is_empty(), "兜底 Reader 看得见 team:eng 列表");
    assert!(
        rows.iter().all(|m| m["viewer_role"] == "reader"),
        "兜底 Reader 的列表逐行 reader：{rows:?}"
    );

    // ACL 行角色先于成员默认：dana 既是 team:eng 的成员 Writer、又有 ACL Reader 行 → reader
    lt.store
        .set_acl("team:eng", "dana", Role::Reader)
        .await
        .unwrap();
    lt.store
        .upsert_team_member("team:eng", "dana", Role::Writer)
        .await
        .unwrap();
    let dana = create_user_via_api(&app, BOOTSTRAP, "dana", false).await;
    let v = get_json(&app, &dana, &format!("/api/memories/{team_id}")).await;
    assert_eq!(v["viewer_role"], "reader", "ACL 行角色先于成员默认");
    let v = get_json(&app, &dana, "/api/memories?scope=team:eng").await;
    let rows = v.as_array().expect("列表应答是数组");
    assert!(
        !rows.is_empty() && rows.iter().all(|m| m["viewer_role"] == "reader"),
        "ACL 行角色的列表逐行同值：{rows:?}"
    );

    // 超管：单条与列表恒 admin
    let v = get_json(&app, &root, &format!("/api/memories/{team_id}")).await;
    assert_eq!(v["viewer_role"], "admin", "超管单条读");
    let v = get_json(&app, &root, "/api/memories?scope=team:eng").await;
    assert!(
        v.as_array()
            .unwrap()
            .iter()
            .all(|m| m["viewer_role"] == "admin"),
        "超管列表读恒 admin"
    );

    // 同一数据面另挂两个 router：单 token 超管 / 无鉴权信任态——都恒 admin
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
    let single = build_router_with_auth(state, Some("tok-viewer".into()));
    let resp = req(
        &single,
        "GET",
        &format!("/api/memories/{team_id}"),
        &auth("tok-viewer"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v["viewer_role"], "admin", "单 token 超管恒 admin");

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
    let noauth = build_router(state);
    let resp = req(&noauth, "GET", &format!("/api/memories/{team_id}"), &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v["viewer_role"], "admin", "无鉴权信任态恒 admin");
    let resp = req(&noauth, "GET", "/api/memories?scope=team:eng", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert!(
        v.as_array()
            .unwrap()
            .iter()
            .all(|m| m["viewer_role"] == "admin"),
        "无鉴权信任态列表读恒 admin"
    );
}

// ---- 转移面越权留痕（#62/#85）：403 落 memories.status_denied、授权与 404 不落 ----

#[tokio::test]
async fn status_denials_are_audited_and_allowed_calls_are_not() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let team_id = seed_mem(
        &state.lt,
        "team:x",
        "anchor-status-denied 留痕正文十个字",
        MemoryStatus::Active,
    )
    .await;
    let (app, ids) = multi_router(state).await;

    // 留痕读面 = 审计浏览 /api/audit（管理门；/api/events 是 skills 订阅面，
    // 只放记忆变更类且 payload 投影收 id 键——带 scope/action 的留痕不出那个面，
    // 负向断言钉住这条防线：往 EVENTS_ROUTE_KINDS 白名单加 kind 由此红）
    let denied_events = |app: &axum::Router, tok: &str| {
        let app = app.clone();
        let tok = tok.to_string();
        async move {
            let resp = req(
                &app,
                "GET",
                "/api/audit?kind=memories.status_denied",
                &auth(&tok),
                "",
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
            v["events"]
                .as_array()
                .expect("events 数组")
                .iter()
                .filter(|e| e["kind"] == "memories.status_denied")
                .cloned()
                .collect::<Vec<_>>()
        }
    };
    let events_route_has_denial = |app: &axum::Router, tok: &str| {
        let app = app.clone();
        let tok = tok.to_string();
        async move {
            let resp = req(&app, "GET", "/api/events?limit=500", &auth(&tok), "").await;
            assert_eq!(resp.status(), StatusCode::OK);
            let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
            v["events"]
                .as_array()
                .expect("events 数组")
                .iter()
                .any(|e| e["kind"] == "memories.status_denied")
        }
    };

    assert!(
        denied_events(&app, &ids.root).await.is_empty(),
        "夹具前提：开局无留痕"
    );

    // bob（writer@team:x）转移面逐端点 403，各落一条留痕（action 点名端点）
    let attempts: [(&str, String, String); 5] = [
        (
            "set_status",
            format!("/api/memories/{team_id}/status"),
            r#"{"status":"archived"}"#.to_string(),
        ),
        (
            "status_batch",
            "/api/memories/status-batch".to_string(),
            format!(r#"{{"ids":["{team_id}"],"status":"archived"}}"#),
        ),
        ("ack", format!("/api/memories/{team_id}/ack"), String::new()),
        (
            "rollback",
            format!("/api/memories/{team_id}/rollback/1"),
            String::new(),
        ),
        (
            "restore",
            format!("/api/memories/{team_id}/restore"),
            String::new(),
        ),
    ];
    for (action, uri, body) in attempts {
        let resp = req(&app, "POST", &uri, &auth_json(&ids.bob), body.as_str()).await;
        if action == "status_batch" {
            // 批量面逐条上报、整体恒 200——越权条目在 results 里 forbidden
            assert_eq!(resp.status(), StatusCode::OK, "[{action}] 批量整体恒 200");
            let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
            assert_eq!(v["results"][0]["ok"], false, "[{action}] 逐条 forbidden");
            assert_eq!(
                v["results"][0]["code"], "forbidden",
                "[{action}] 逐条 forbidden"
            );
        } else {
            assert_eq!(
                resp.status(),
                StatusCode::FORBIDDEN,
                "[{action}] writer 应 403"
            );
        }
        let ev = denied_events(&app, &ids.root).await;
        let last = ev
            .iter()
            .find(|e| e["payload"]["action"] == action)
            .unwrap_or_else(|| panic!("[{action}] 留痕应已落"));
        assert_eq!(last["payload"]["memory_id"], team_id, "[{action}]");
        assert_eq!(last["payload"]["scope"], "team:x", "[{action}]");
        assert_eq!(last["payload"]["needed"], "admin", "[{action}]");
        assert_eq!(last["actor"], "human:bob", "[{action}] actor 记会话身份");
    }

    // carol（admin@team:x）同面 200/204，授权操作零留痕
    let before = denied_events(&app, &ids.root).await.len();
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &auth_json(&ids.carol),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        denied_events(&app, &ids.root).await.len(),
        before,
        "授权操作不落留痕"
    );

    // 缺 id 的 404 不落留痕（预取 None 不出 403 面）
    let resp = req(
        &app,
        "POST",
        "/api/memories/does-not-exist/status",
        &auth_json(&ids.bob),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        denied_events(&app, &ids.root).await.len(),
        before,
        "404 不落留痕"
    );

    // reader（alice）同样 403 留痕（矩阵另一格：读者身份打转移面）
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{team_id}/status"),
        &auth_json(&ids.alice),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let ev = denied_events(&app, &ids.root).await;
    let alice_ev = ev
        .iter()
        .find(|e| e["actor"] == "human:alice")
        .expect("reader 的留痕应已落");
    assert_eq!(alice_ev["payload"]["action"], "set_status", "reader 留痕");

    // 负向：留痕不出 skills 订阅面 /api/events（EVENTS_ROUTE_KINDS 白名单外的
    // kind 不回显——带 scope/action 的审计字段不进 authed 恒可读路由）
    assert!(
        !events_route_has_denial(&app, &ids.root).await,
        "memories.status_denied 不应出 /api/events 订阅面"
    );
}
