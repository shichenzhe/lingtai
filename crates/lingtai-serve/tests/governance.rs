//! M12-TB 写入门禁（require_approval）集成测试（oneshot 驱动真实 router；
//! tempdir 作 data_dir）。
//!
//! 覆盖面（brief 修项 1 + R-M12-2 裁决）：
//! - upsert-by-source（watch push 的服务端落点）：命中 → pending（响应
//!   如实反映）、未命中 → active（现状保持）；update 分支（编辑既有）
//!   不设门；
//! - REST save / MCP mem_add：恒 pending（M1 起审核队列现状——门禁对
//!   这两面天然满足，零行为变化，测试锁定不变量）；
//! - 超管同受门（治理开关不分身份）；
//! - PATCH 编辑既有不设门；
//! - 缺省空门 = 现状直通（零漂移）。

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header;
use lingtai_core::Lingtai;
use lingtai_core::model::MemoryStatus;
use lingtai_mcp::{AddMemoryRequest, DirectBackend, MemServer};
use lingtai_serve::auth::AuthIdentities;
use lingtai_serve::governance::{GovernanceCfg, GovernanceGate};
use lingtai_serve::{AppState, build_router, build_router_with_identities};
use tower::ServiceExt;

/// 测试数据目录守卫（同 tests/auth.rs：tantivy 收尾线程异步，小步重试清理）。
struct DataDir {
    inner: Option<tempfile::TempDir>,
}

impl DataDir {
    fn new() -> Self {
        DataDir {
            inner: Some(tempfile::tempdir().unwrap()),
        }
    }

    fn path(&self) -> &Path {
        self.inner.as_ref().unwrap().path()
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let p = self.inner.take().unwrap().keep();
        for attempt in 0..40 {
            match std::fs::remove_dir_all(&p) {
                Ok(()) => return,
                Err(e) if attempt == 39 => {
                    eprintln!("DataDir 清理 40 次重试后仍失败（{e}）：{p:?}")
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(25)),
            }
        }
    }
}

/// 指定门禁的测试态（`patterns = &[]` 即缺省空门 = 现状）。
fn state_with_gate(dir: &Path, patterns: &[&str]) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(lt.clone(), "personal:hjx", "default"));
    let cfg = GovernanceCfg {
        require_approval: patterns.iter().map(|s| s.to_string()).collect(),
    };
    AppState {
        lt,
        governance: GovernanceGate::build(&cfg).unwrap(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
    }
}

async fn post_json(app: &axum::Router, uri: &str, body: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn patch_json(app: &axum::Router, uri: &str, body: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn body_json(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// watch push 形状的请求体（mtime 取当前纪元秒——新 source 分支不参与仲裁）。
fn upsert_body(source: &str, scope: &str, body: &str) -> String {
    let mtime = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    format!(
        r#"{{"source": "{source}", "scope": "{scope}", "body": "{body}", "tags": [], "mtime": {mtime}}}"#
    )
}

async fn status_of(lt: &Lingtai, id: &str) -> MemoryStatus {
    lt.store.get_memory(id).await.unwrap().unwrap().status
}

// ---- upsert-by-source（watch push 的服务端落点）：唯一改变落点的面 ----

/// 命中列表 → 新 source 落 **pending**（响应如实反映）；未命中 → active
/// （现状保持）。
#[tokio::test]
async fn upsert_hit_lands_pending_miss_lands_active() {
    let dir = DataDir::new();
    let state = state_with_gate(dir.path(), &["team:*"]);
    let app = build_router(state.clone());

    // 命中：team:eng 被 team:* 前缀匹配（M11 同语义）
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &upsert_body("lt:file:notes/a.md", "team:eng", "团队库写入的正文。"),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["created"], true, "新 source：{v}");
    assert_eq!(v["status"], "pending", "响应须如实反映落点状态：{v}");
    let hit_id = v["id"].as_str().unwrap().to_string();
    assert_eq!(status_of(&state.lt, &hit_id).await, MemoryStatus::Pending);

    // 未命中：personal:hjx 不在列表 → active（现状直通）
    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &upsert_body("lt:file:notes/b.md", "personal:hjx", "个人库写入的正文。"),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["created"], true, "新 source：{v}");
    assert_eq!(v["status"], "active", "未命中 = 现状直落 active：{v}");
    let miss_id = v["id"].as_str().unwrap().to_string();
    assert_eq!(status_of(&state.lt, &miss_id).await, MemoryStatus::Active);
}

/// 空门（缺省配置）→ 所有写入现状直通（零漂移铁则）。
#[tokio::test]
async fn empty_gate_is_bit_for_bit_passthrough() {
    let dir = DataDir::new();
    let state = state_with_gate(dir.path(), &[]);
    let app = build_router(state.clone());

    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &upsert_body("lt:file:notes/a.md", "team:eng", "空门下照常直落的正文。"),
    )
    .await;
    let v = body_json(resp).await;
    assert_eq!(v["status"], "active", "缺省空列表 = 现状：{v}");
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(status_of(&state.lt, &id).await, MemoryStatus::Active);
}

/// update 分支（既有 source 内容变化）= "编辑既有"，不设门：active 条目
/// 更新后保持 active（R-M12-2：版本链可回滚，新写入才是投毒面）。
#[tokio::test]
async fn upsert_update_branch_not_gated() {
    let dir = DataDir::new();
    let state = state_with_gate(dir.path(), &["team:*"]);
    let app = build_router(state.clone());

    // 播种一条 active 既有条目（绕过门：空门时期写入，或直接门面直种）
    let seeded = state
        .lt
        .add(lingtai_core::model::NewMemory {
            type_: lingtai_core::model::MemoryType::Episodic,
            scope: "team:eng".into(),
            title: None,
            body: "旧正文内容。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:file:notes/c.md".into()],
            expires_at: None,
        })
        .await
        .unwrap();

    let resp = post_json(
        &app,
        "/api/memories/upsert-by-source",
        &upsert_body("lt:file:notes/c.md", "team:eng", "编辑后的新正文内容。"),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["created"], false, "既有 source：{v}");
    assert_eq!(v["skipped_stale"], false);
    assert_eq!(v["status"], "active", "编辑既有不设门：保持原状态：{v}");
    assert_eq!(v["id"].as_str().unwrap(), seeded.id);
    assert_eq!(status_of(&state.lt, &seeded.id).await, MemoryStatus::Active);
}

// ---- REST save / MCP mem_add：恒 pending（M1 审核队列现状，门禁天然满足）----

/// REST save（POST /api/memories）与 MCP mem_add（DirectBackend，/mcp 面
/// 与网关 REST 面同经此处）命中门禁 scope → pending；未命中 → 同样
/// pending（M1 起现状——mem_add 恒进审核队列，早于本门禁；本测试锁定
/// 该不变量而非新行为）。
#[tokio::test]
async fn rest_save_and_mcp_add_land_pending_under_gate() {
    let dir = DataDir::new();
    let state = state_with_gate(dir.path(), &["team:*"]);
    let app = build_router(state.clone());

    // REST save（命中面）
    let resp = post_json(
        &app,
        "/api/memories",
        r#"{"type":"semantic","body":"团队库规则正文，超过十个字符。","scope":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::CREATED);
    let v = body_json(resp).await;
    assert_eq!(v["status"], "pending", "REST save 命中门：{v}");
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(status_of(&state.lt, &id).await, MemoryStatus::Pending);

    // MCP mem_add 面（DirectBackend.add —— /mcp 挂载与网关的同一落点）
    let dto = state
        .mcp
        .backend
        .add(AddMemoryRequest {
            type_: "feedback".into(),
            body: "回答一律附迁移步骤。".into(),
            title: None,
            scope: Some("team:eng".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
        })
        .await
        .unwrap();
    assert_eq!(dto.status, "pending", "MCP mem_add 命中门：{dto:?}");
    assert_eq!(status_of(&state.lt, &dto.id).await, MemoryStatus::Pending);
}

// ---- 超管同受门 ----

/// 治理开关不分身份：超管 token 的 watch push 命中列表同样落 pending。
#[tokio::test]
async fn superuser_equally_gated() {
    let dir = DataDir::new();
    let state = state_with_gate(dir.path(), &["team:*"]);
    let ids = AuthIdentities::single_super("tok-m12-root".to_string());
    let app = build_router_with_identities(state.clone(), Some(ids));

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/memories/upsert-by-source")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer tok-m12-root")
                .body(Body::from(upsert_body(
                    "lt:file:notes/root.md",
                    "team:eng",
                    "超管推送的正文。",
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK, "超管有权写 team");
    let v = body_json(resp).await;
    assert_eq!(
        v["status"], "pending",
        "超管同受门（治理开关不分身份）：{v}"
    );
    let id = v["id"].as_str().unwrap().to_string();
    assert_eq!(status_of(&state.lt, &id).await, MemoryStatus::Pending);
}

// ---- PATCH 编辑既有不设门 ----

/// PATCH 门禁 scope 内的 active 条目：编辑后保持 active（版本链可回滚，
/// 新写入才是投毒面——R-M12-2）。
#[tokio::test]
async fn patch_not_gated() {
    let dir = DataDir::new();
    let state = state_with_gate(dir.path(), &["team:*"]);
    let app = build_router(state.clone());

    let seeded = state
        .lt
        .add(lingtai_core::model::NewMemory {
            type_: lingtai_core::model::MemoryType::Semantic,
            scope: "team:eng".into(),
            title: Some("待编辑条目".into()),
            body: "PATCH 前的正文内容，超过十个字符。".into(),
            confidence: 0.7,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
        })
        .await
        .unwrap();

    let resp = patch_json(
        &app,
        &format!("/api/memories/{}", seeded.id),
        r#"{"body":"PATCH 后的正文内容，同样超过十个字符。"}"#,
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let v = body_json(resp).await;
    assert_eq!(v["status"], "active", "PATCH 编辑既有不设门：{v}");
    assert_eq!(status_of(&state.lt, &seeded.id).await, MemoryStatus::Active);
}
