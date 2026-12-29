//! M56 Task 4（spec §1/§2/§6）：per-user 导出/抹除 REST 端点行为测试。
//!
//! - `GET /api/users/{u}/export?format=jsonl|md|zip`：三格式内容（jsonl 逐 kind
//!   计数与字段 / md frontmatter）+ 全 status 行 + 权限矩阵（本人✓/超管✓/
//!   普通他人 404 与无行同文案防探测（M53 同款）/未认证 401）+ 404 用户不
//!   存在 + format 非法 400（三值文案）+ zip OKF 树（root 目录与条目布局
//!   + 他人/共享零混入）+ 无鉴权形态退化全库（owner=default）；
//! - `POST /api/users/{u}/purge`：仅超管（普通 403 / 无鉴权放行=trusted）+
//!   404 + 两档 counts（memories/full）+ 幂等重跑全 0 + **索引探针**
//!   （sqlite+tantivy：purge 前能搜到的 u1 记忆 purge 后不命中、他人照旧
//!   ——多 id 集 ≥2 批量删，T3 移交；幂等重跑覆盖索引一致性，选此注明）；
//! - T2 移交：匿名化对 feedback 事件只改写 actor（payload.memory_id
//!   保留——事件落在幸存共享记忆上，计数面无感）；
//! - e2e：真 `run(cfg)` 起服——多用户装配 → 落数据 → 超管 export 核对 →
//!   purge full → 404 复验/残留断言/tombstone 在场（tests/serve.rs
//!   spawn_run_serve 惯例）。

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, ServeConfig, build_router, run};
use lingtai_types::model::{MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript};
use std::path::Path;
use tower::ServiceExt;

use common::{DataDir, authed_test_app, create_user_token};

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-m56-t4-bootstrap";

/// 无鉴权模式 router（transcripts_list.rs 同款：与 authed_test_app 共享
/// 同一 `Arc<Lingtai>`，鉴权形态独立——不挂中间件 = ScopeGuard 信任态）。
fn noauth_router(lt: &Arc<Lingtai>) -> axum::Router {
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
        mcp: MemServer {
            backend: Arc::new(DirectBackend::with_defaults(Arc::clone(lt))),
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
    };
    build_router(state)
}

/// 任意 method + 可选 Bearer + body 的请求，返回 (status, headers, body)。
async fn raw_req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    if !body.is_empty() {
        b = b.header("content-type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

/// JSON 响应（断言面是 JSON 的请求）。
async fn json_req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let (status, _h, bytes) = raw_req(app, method, uri, bearer, body).await;
    let v = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
        })
    };
    (status, v)
}

/// 落一条记忆（全字段可控——status 含 conflict/archived 供导出面断言）。
async fn seed_mem(lt: &Lingtai, scope: &str, body: &str, status: MemoryStatus) -> String {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: None,
            body: body.into(),
            confidence: 0.5,
            status,
            tags: vec!["m56".into()],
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

/// 落一条转录（owner 直控——store 面播种，不经 token 解析）。
async fn seed_transcript(lt: &Lingtai, owner: &str, session_id: &str, content: &str) -> String {
    let t = lt
        .store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: owner.into(),
                machine: "m56-box".into(),
                project: "lingtai".into(),
                session_id: session_id.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record;
    t.id
}

// ---- export ----

/// jsonl 双 kind 计数与字段 + 响应头 + 过滤口径（他人/共享 scope 不混入）。
#[tokio::test]
async fn export_jsonl_kinds_fields_and_headers() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let _u2 = create_user_token(&app, BOOTSTRAP, "u2").await;

    // u1：personal:u1 全 status 四行 + 三段子 scope 一行（判主子树）
    let id_active = seed_mem(
        &lt,
        "personal:u1",
        "capybara 会议记要",
        MemoryStatus::Active,
    )
    .await;
    let _id_pending = seed_mem(&lt, "personal:u1", "待确认事项", MemoryStatus::Pending).await;
    let _id_conflict = seed_mem(&lt, "personal:u1", "冲突行", MemoryStatus::Conflict).await;
    let _id_archived = seed_mem(&lt, "personal:u1", "归档行", MemoryStatus::Archived).await;
    let _id_sub = seed_mem(&lt, "personal:u1:proj", "子树行", MemoryStatus::Active).await;
    // 混入面：共享 scope 与他人 personal（不得进 u1 导出）
    let _team = seed_mem(&lt, "team:eng", "团队共享约定", MemoryStatus::Active).await;
    let _other = seed_mem(&lt, "personal:u2", "他人记忆", MemoryStatus::Active).await;
    let _t1 = seed_transcript(&lt, "u1", "s-u1", "u1 的会话原文").await;
    let _t2 = seed_transcript(&lt, "u2", "s-u2", "u2 的会话原文").await;

    let (status, headers, bytes) =
        raw_req(&app, "GET", "/api/users/u1/export", Some(BOOTSTRAP), "").await;
    assert_eq!(status, StatusCode::OK, "超管导出 u1 应 200");
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default(),
        "application/x-ndjson",
        "jsonl 缺省形态的 Content-Type"
    );
    let cd = headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(cd, "attachment; filename=\"lingtai-export-u1.jsonl\"");

    let text = String::from_utf8(bytes).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines.len(),
        7,
        "meta 1 + memory 5 + transcript 1（实际：{text}）"
    );

    // 首行 meta：kind/username/generated_at/counts
    let meta: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(meta["kind"], "export.meta");
    assert_eq!(meta["username"], "u1");
    assert!(
        meta["generated_at"]
            .as_str()
            .is_some_and(|s| s.contains('T')),
        "generated_at 应是 RFC3339 形态：{}",
        meta["generated_at"]
    );
    assert_eq!(
        meta["counts"]["memories"], 5,
        "personal:u1 全 status + 子树"
    );
    assert_eq!(meta["counts"]["transcripts"], 1);

    // memory 行：kind + 全字段；全 status 在；scope 过滤口径
    let mut statuses: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    for line in &lines[1..] {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        match v["kind"].as_str() {
            Some("memory") => {
                assert!(v["id"].as_str().is_some_and(|s| !s.is_empty()));
                assert_eq!(v["type"], "episodic");
                assert!(v["scope"].as_str().unwrap().starts_with("personal:u1"));
                assert!(v["title"].is_null());
                assert!(v["body"].as_str().is_some_and(|s| !s.is_empty()));
                assert_eq!(v["confidence"], 0.5);
                assert!(v["tags"].is_array());
                assert!(v["sources"].is_array());
                assert!(v["created_at"].as_str().is_some());
                assert!(v["modified_at"].as_str().is_some());
                assert!(
                    v["occurred_at"].as_str().is_some_and(|s| !s.is_empty()),
                    "occurred_at 恒在"
                );
                assert!(v["pinned"].as_bool().is_some(), "pinned 恒在");
                assert!(v["last_accessed_at"].is_null());
                // 时间三字段随行（普通行为 null）
                for k in ["expires_at", "trigger_at", "fired_at"] {
                    assert!(
                        v.get(k).is_some_and(serde_json::Value::is_null),
                        "memory 行应含 {k} 键（普通行为 null）：{v}"
                    );
                }
                statuses.push(v["status"].as_str().unwrap().to_string());
                ids.push(v["id"].as_str().unwrap().to_string());
            }
            Some("transcript") => {
                assert_eq!(v["owner"], "u1");
                assert_eq!(v["machine"], "m56-box");
                assert_eq!(v["session_id"], "s-u1");
                assert_eq!(v["agent"], "claude-code");
                assert_eq!(v["content"], "u1 的会话原文");
                assert!(v["at"].as_str().is_some());
                assert!(v["project"].as_str().is_some());
            }
            other => panic!("未知 kind：{other:?}（行：{line}）"),
        }
    }
    let mut want: Vec<&str> = vec!["active", "pending", "conflict", "archived", "active"];
    statuses.sort_unstable();
    want.sort_unstable();
    let want: Vec<String> = want.into_iter().map(String::from).collect();
    assert_eq!(statuses, want, "全 status 行都在（spec §1）");
    assert!(ids.contains(&id_active));
    // 他人/共享零混入（R-M56-5 导出面）
    assert!(!text.contains("团队共享约定"));
    assert!(!text.contains("他人记忆"));
    assert!(!text.contains("u2 的会话原文"));
}

/// 个人导出 jsonl 的 memory 行带全时间三字段（`expires_at` / `trigger_at`
/// / `fired_at`）：设值的行原值随行（与库内读回一致），普通行键在场且
/// 为 null。
#[tokio::test]
async fn export_jsonl_memory_rows_carry_time_fields() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let _plain = seed_mem(&lt, "personal:u1", "普通行", MemoryStatus::Active).await;
    let ttl = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:u1".into(),
            title: None,
            body: "带到期与触发行的正文".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: Some("2027-01-01T00:00:00Z".into()),
            trigger_at: Some("2026-12-20T09:00:00Z".into()),
            fired_at: Some("2026-12-20T09:00:01Z".into()),
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap()
        .id;
    // 库内读回做基准（时间字段可能被归一化，不拿字面量比）
    let stored = lt.get(&ttl).await.unwrap().expect("播种行应在库");

    let (status, _headers, bytes) =
        raw_req(&app, "GET", "/api/users/u1/export", Some(BOOTSTRAP), "").await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(bytes).unwrap();
    let rows: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|v: &serde_json::Value| v["kind"] == "memory")
        .collect();
    assert_eq!(rows.len(), 2, "{text}");
    for v in &rows {
        for k in ["expires_at", "trigger_at", "fired_at"] {
            assert!(v.get(k).is_some(), "memory 行应含 {k} 键：{v}");
        }
        if v["id"] == ttl.as_str() {
            assert_eq!(v["expires_at"], serde_json::json!(stored.expires_at), "{v}");
            assert_eq!(v["trigger_at"], serde_json::json!(stored.trigger_at), "{v}");
            assert_eq!(v["fired_at"], serde_json::json!(stored.fired_at), "{v}");
            assert!(!v["expires_at"].is_null(), "设值行不得被导成 null");
        } else {
            assert!(
                ["expires_at", "trigger_at", "fired_at"]
                    .iter()
                    .all(|k| v[*k].is_null()),
                "普通行时间三字段为 null：{v}"
            );
        }
    }
}

/// md 形态：头部（用户名/时间/计数）+ memory_md/transcript_md 逐条拼接。
#[tokio::test]
async fn export_md_frontmatter_and_content() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let u1 = create_user_token(&app, BOOTSTRAP, "u1").await;

    let _a = seed_mem(
        &lt,
        "personal:u1",
        "capybara 会议记要",
        MemoryStatus::Active,
    )
    .await;
    let _c = seed_mem(&lt, "personal:u1", "冲突行内容", MemoryStatus::Conflict).await;
    let _t = seed_transcript(&lt, "u1", "s-u1", "u1 的会话原文全文").await;

    // 本人导出本人（R-M56-4 权限面的正向臂）
    let (status, headers, bytes) =
        raw_req(&app, "GET", "/api/users/u1/export?format=md", Some(&u1), "").await;
    assert_eq!(status, StatusCode::OK, "本人导本人应 200");
    assert!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .starts_with("text/markdown"),
        "md 形态 Content-Type"
    );
    let cd = headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(cd, "attachment; filename=\"lingtai-export-u1.md\"");

    let md = String::from_utf8(bytes).unwrap();
    // 导出头部（用户名/时间/计数）
    assert!(md.contains("user: u1"), "头部应含用户名：{md}");
    assert!(md.contains("generated: "));
    assert!(md.contains("memories: 2"));
    assert!(md.contains("transcripts: 1"));
    // memory_md frontmatter（core export.rs 同款口径）
    assert!(md.contains("---\ntype: episodic"));
    assert!(md.contains("scope: personal:u1"));
    assert!(md.contains("status: conflict"), "全 status 可辨别");
    assert!(md.contains("capybara 会议记要"));
    // transcript_md frontmatter + 原文
    assert!(md.contains("## transcripts"));
    assert!(md.contains("owner: u1"));
    assert!(md.contains("session_id: s-u1"));
    assert!(md.contains("u1 的会话原文全文"));
}

/// zip 形态：同 md 面投影按 OKF 树打包（顶层目录 = 文件名 stem，无
/// 时间戳）；条目布局走树渲染单点，文件内容与磁盘面逐字节同款；
/// 他人/共享 scope 与他人 transcripts 零混入（jsonl 用例同款混入面种子）。
#[tokio::test]
async fn export_zip_okf_tree_and_isolation() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let _u2 = create_user_token(&app, BOOTSTRAP, "u2").await;

    let id_a = seed_mem(
        &lt,
        "personal:u1",
        "capybara 会议记要",
        MemoryStatus::Active,
    )
    .await;
    let _id_c = seed_mem(&lt, "personal:u1", "冲突行内容", MemoryStatus::Conflict).await;
    let id_t = seed_transcript(&lt, "u1", "s-u1", "u1 的会话原文全文").await;
    // 混入面：共享 scope / 他人 personal / 他人 transcripts（不得进 u1 的 zip）
    let _team = seed_mem(&lt, "team:eng", "团队共享约定", MemoryStatus::Active).await;
    let _other = seed_mem(&lt, "personal:u2", "他人记忆", MemoryStatus::Active).await;
    let _t_other = seed_transcript(&lt, "u2", "s-u2", "u2 的会话原文").await;

    let (status, headers, bytes) = raw_req(
        &app,
        "GET",
        "/api/users/u1/export?format=zip",
        Some(&u1),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "本人导本人 zip 应 200");
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default(),
        "application/zip",
        "zip 形态 Content-Type"
    );
    let cd = headers
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(cd, "attachment; filename=\"lingtai-export-u1.zip\"");
    assert_eq!(&bytes[..4], b"PK\x03\x04", "zip 魔数");

    // 解开断言：顶层目录条目（单层包裹）+ OKF 树布局（personal/u1 +
    // transcripts/u1 + INDEX.md——root = 文件名 stem，无时间戳）
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let names: Vec<String> = (0..z.len())
        .map(|i| z.by_index_raw(i).unwrap().name().to_string())
        .collect();
    let root = "lingtai-export-u1";
    assert!(
        names.contains(&format!("{root}/")),
        "顶层目录条目：{names:?}"
    );
    let p_a = format!("{root}/personal/u1/memories/{id_a}.md");
    assert!(names.contains(&p_a), "personal 记忆文件：{names:?}");
    assert!(
        names.contains(&format!("{root}/transcripts/u1/{id_t}.md")),
        "u1 transcripts 条目：{names:?}"
    );
    assert!(
        names.contains(&format!("{root}/INDEX.md")),
        "INDEX：{names:?}"
    );
    // 他人/共享零混入（per-user 口径——jsonl 用例同款负向）
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with(&format!("{root}/team/"))),
        "team 前缀零残留：{names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with(&format!("{root}/personal/u2/"))),
        "他人 personal 零残留：{names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with(&format!("{root}/transcripts/u2/"))),
        "他人 transcripts 零残留：{names:?}"
    );

    // 文件内容 = 树渲染单点同款：memory 文件与 memory_md 逐字节；
    // transcript 不截断（max_chars=0 同 md 面），frontmatter + 原文
    let stored = lt.get(&id_a).await.unwrap().expect("播种行应在库");
    let mut s = String::new();
    std::io::Read::read_to_string(&mut z.by_name(&p_a).unwrap(), &mut s).unwrap();
    assert!(
        s == lingtai_store::export::memory_md(&stored),
        "文件全文 = memory_md（树渲染单点同款）：{s}"
    );
    let mut tf = String::new();
    std::io::Read::read_to_string(
        &mut z
            .by_name(&format!("{root}/transcripts/u1/{id_t}.md"))
            .unwrap(),
        &mut tf,
    )
    .unwrap();
    assert!(tf.contains("owner: u1"), "transcript frontmatter：{tf}");
    assert!(tf.contains("u1 的会话原文全文"), "原文不截断：{tf}");
}

/// 权限矩阵（spec §6）：本人✓ / 超管✓ / 普通他人 404 与无行同文案 /
/// 未认证 401 / 用户不存在 404 / format 非法 400（三值文案）。
#[tokio::test]
async fn export_permission_matrix_and_validation() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let u2 = create_user_token(&app, BOOTSTRAP, "u2").await;
    let _ = seed_mem(&lt, "personal:u1", "矩阵用记忆", MemoryStatus::Active).await;

    // 本人 ✓（正向臂在 md 测试覆盖，这里补 jsonl）
    let (s, _, _) = raw_req(&app, "GET", "/api/users/u1/export", Some(&u1), "").await;
    assert_eq!(s, StatusCode::OK);
    // 超管 ✓
    let (s, _, _) = raw_req(&app, "GET", "/api/users/u1/export", Some(BOOTSTRAP), "").await;
    assert_eq!(s, StatusCode::OK);

    // 普通他人 → 404，且与「用户不存在」同文案同码（M53 防探测同款）。
    // 同文案对照：另一 app 实例（u1 不存在）超管请求同名用户——建一号
    // 使 users 表有行（R-M56-12：users 前置读仅多用户形态生效，空表 =
    // 信任态 200）。
    let dir2 = DataDir::new();
    let (app2, _lt2) = authed_test_app(dir2.path(), BOOTSTRAP);
    let _occupant = create_user_token(&app2, BOOTSTRAP, "occupant").await;
    let (s_ghost, _, ghost_bytes) =
        raw_req(&app2, "GET", "/api/users/u1/export", Some(BOOTSTRAP), "").await;
    assert_eq!(s_ghost, StatusCode::NOT_FOUND, "多用户形态用户不存在应 404");
    let (s_probe, _, probe_bytes) =
        raw_req(&app, "GET", "/api/users/u1/export", Some(&u2), "").await;
    assert_eq!(s_probe, StatusCode::NOT_FOUND, "普通他人应 404（防探测）");
    assert_eq!(
        String::from_utf8_lossy(&probe_bytes),
        String::from_utf8_lossy(&ghost_bytes),
        "越权 404 与无行 404 必须同文案（不泄漏存在性）"
    );

    // 未认证（带身份表但无 token）→ 401
    let (s, _, _) = raw_req(&app, "GET", "/api/users/u1/export", None, "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // format 非法 → 400（R-① 修复回合裁定：沿 serve Query 面惯例——
    // explain/direction/status 同款；purge body 面 422 各随其面）；zip 进
    // 白名单后文案更新为三值指路
    let (s, body) = json_req(
        &app,
        "GET",
        "/api/users/u1/export?format=csv",
        Some(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "format 非法应 400：{body}");
    assert_eq!(
        body["error"].as_str().unwrap(),
        "parameter `format` accepts `jsonl`, `md`, or `zip`; got \"csv\"",
        "三值指路文案：{body}"
    );
    // 白名单外任意值仍 400（补 bogus 臂——同文案）
    let (s, body) = json_req(
        &app,
        "GET",
        "/api/users/u1/export?format=bogus",
        Some(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "format=bogus 应 400：{body}");
    assert_eq!(
        body["error"].as_str().unwrap(),
        "parameter `format` accepts `jsonl`, `md`, or `zip`; got \"bogus\"",
        "bogus 同三值文案：{body}"
    );

    // M5：显式空串 / 纯空白 → 400（沿 Query 惯例「拼错立即可见」——
    // 不得静默折回缺省 jsonl）
    let (s, _, _) = raw_req(
        &app,
        "GET",
        "/api/users/u1/export?format=",
        Some(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "format= 空串应 400");
    let (s, _, _) = raw_req(
        &app,
        "GET",
        "/api/users/u1/export?format=%20%20",
        Some(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "format= 纯空白应 400");
}

/// 无鉴权形态：owner 恒 default 退化全库（不构造视图、不读 users 表）。
#[tokio::test]
async fn export_noauth_degenerates_to_default_full_library() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _ = app; // 建号不必要：无鉴权形态本就不查 users 表
    let _m1 = seed_mem(&lt, "personal:default", "全库行一", MemoryStatus::Active).await;
    let _m2 = seed_mem(&lt, "personal:default", "全库行二", MemoryStatus::Pending).await;
    let _m3 = seed_mem(&lt, "personal:other", "他人行", MemoryStatus::Active).await;
    let _t = seed_transcript(&lt, "default", "s-d", "default 的原文").await;

    let noauth = noauth_router(&lt);
    let (status, headers, bytes) =
        raw_req(&noauth, "GET", "/api/users/default/export", None, "").await;
    assert_eq!(status, StatusCode::OK, "无鉴权形态 default 导出应放行");
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default(),
        "application/x-ndjson"
    );
    let text = String::from_utf8(bytes).unwrap();
    let meta: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(
        meta["counts"]["memories"], 2,
        "per-user 退化 = default 名下全库"
    );
    assert_eq!(meta["counts"]["transcripts"], 1);
    assert!(text.contains("全库行一") && text.contains("全库行二"));
    assert!(
        !text.contains("他人行"),
        "他人 personal 仍不混入（口径是 per-user）"
    );

    // 信任态无 users 表前置读：任意 u 可达（空 bundle 200，不 404）
    let (status, _, bytes) = raw_req(&noauth, "GET", "/api/users/ghost/export", None, "").await;
    assert_eq!(status, StatusCode::OK, "无鉴权信任态不查 users 表");
    let meta = text_lines_first(&bytes).expect("ghost 导出应有 meta 首行");
    assert_eq!(meta["counts"]["memories"], 0);
}

/// 首行 JSON 解析 helper（noauth ghost 用例）。
fn text_lines_first(bytes: &[u8]) -> Option<serde_json::Value> {
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(text.lines().next()?).ok()
}

/// R-M56-12 单 token 信任态臂：users 前置读不生效（users 表无行且无
/// LDAP = 非多用户形态）——`GET /api/users/default/export` = 全库（M8 形态
/// `build_router_with_auth`：单 token 映射超管 "default"，身份不入 users
/// 表，default 名下即全库）；ghost u = 空 bundle 200。
#[tokio::test]
async fn export_single_token_trusted_full_library() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let _m1 = seed_mem(
        &lt,
        "personal:default",
        "单 token 全库行一",
        MemoryStatus::Active,
    )
    .await;
    let _m2 = seed_mem(
        &lt,
        "personal:default",
        "单 token 全库行二",
        MemoryStatus::Active,
    )
    .await;
    let _t = seed_transcript(&lt, "default", "s-st", "单 token 原文").await;

    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
        mcp: MemServer {
            backend: Arc::new(DirectBackend::with_defaults(Arc::clone(&lt))),
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
    };
    let app = lingtai_server::build_router_with_auth(state, Some("tok-m56-single".into()));

    // default 导出 = 全库（不带 404——单 token 信任态无身份库可查）
    let (status, _, bytes) = raw_req(
        &app,
        "GET",
        "/api/users/default/export",
        Some("tok-m56-single"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "单 token 形态 default 导出应 200");
    let meta = text_lines_first(&bytes).expect("default 导出应有 meta 首行");
    assert_eq!(meta["counts"]["memories"], 2, "default 部署 = 全库：{meta}");
    assert_eq!(meta["counts"]["transcripts"], 1);
    // ghost u = 空 bundle 200（谓词直取，不过前置读）
    let (status, _, bytes) = raw_req(
        &app,
        "GET",
        "/api/users/ghost/export",
        Some("tok-m56-single"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "单 token 信任态 ghost 不 404");
    let meta = text_lines_first(&bytes).expect("ghost 导出应有 meta 首行");
    assert_eq!(meta["counts"]["memories"], 0);
}

/// R-M56-12 无鉴权信任态 purge 臂：users 表无行且无 LDAP = 非多用户形态
/// ——purge 对任意 u 对称可达（空集幂等全 0 + tombstone 由 core 落）。
#[tokio::test]
async fn purge_noauth_ghost_idempotent_zero_counts() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let noauth = noauth_router(&lt);

    let (s, counts) = json_req(&noauth, "POST", "/api/users/ghost/purge", None, "{}").await;
    assert_eq!(
        s,
        StatusCode::OK,
        "信任态 ghost purge 应 200（不过前置读）：{counts}"
    );
    for key in [
        "memories",
        "versions",
        "vectors",
        "edges",
        "entities",
        "entity_relations",
        "transcripts",
        "handoffs",
        "events_anonymized",
        "surviving_versions_anonymized",
    ] {
        assert_eq!(counts[key], 0, "空集幂等全 0（{key}）：{counts}");
    }
    // 重跑仍 200 全 0（幂等）
    let (s, counts2) = json_req(&noauth, "POST", "/api/users/ghost/purge", None, "{}").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(counts2["memories"], 0, "{counts2}");
}

// ---- purge ----

/// 权限面：普通用户 403（门先于 body 解析）；404 用户不存在；无鉴权
/// 信任态放行（user_management_denied 族 None 分支）。
#[tokio::test]
async fn purge_admin_gate_and_404_and_noauth_trusted() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let _u2 = create_user_token(&app, BOOTSTRAP, "u2").await;
    let _ = seed_mem(&lt, "personal:u1", "门测记忆", MemoryStatus::Active).await;

    // 普通用户 purge 自己 → 403
    let (s, body) = json_req(&app, "POST", "/api/users/u1/purge", Some(&u1), "{}").await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "普通用户不可自毁（R-M56-4）：{body}"
    );
    // 普通用户 purge 他人 → 403；坏 body 仍 403（门先于 body 面）
    let (s, _) = json_req(
        &app,
        "POST",
        "/api/users/u2/purge",
        Some(&u1),
        "{\"scope\":\"bogus\"}",
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // 超管 + 用户不存在 → 404
    let (s, _) = json_req(
        &app,
        "POST",
        "/api/users/ghost/purge",
        Some(BOOTSTRAP),
        "{}",
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // scope 非法 → 422（缺省 memories、值域 memories|full）
    let (s, body) = json_req(
        &app,
        "POST",
        "/api/users/u1/purge",
        Some(BOOTSTRAP),
        r#"{"scope":"bogus"}"#,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "scope 非法应 422：{body}"
    );
    // 键在场但值非串（null / 数字）→ 422——破坏性端点不静默重释为缺省
    // （Important-1：原实现 as_str() 折叠 None → 静默落 memories 档）
    let (s, body) = json_req(
        &app,
        "POST",
        "/api/users/u1/purge",
        Some(BOOTSTRAP),
        r#"{"scope":null}"#,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "scope=null 应 422：{body}"
    );
    let (s, body) = json_req(
        &app,
        "POST",
        "/api/users/u1/purge",
        Some(BOOTSTRAP),
        r#"{"scope":42}"#,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "scope=42 应 422：{body}"
    );
    // 非对象 JSON body（数组/数字/字符串/整 body null）→ 422——scope 键只在
    // 对象 body 上有语义，折叠成缺省 memories 档会静默重释破坏性端点
    // （T4 复审 Minor：与 Important-1「值非串不折叠」同裁定面，body 整体
    // 非对象同理拒收）
    for bad in [r#"[1,2]"#, "42", r#""hi""#, "null"] {
        let (s, body) = json_req(&app, "POST", "/api/users/u1/purge", Some(BOOTSTRAP), bad).await;
        assert_eq!(
            s,
            StatusCode::UNPROCESSABLE_ENTITY,
            "非对象 body {bad} 应 422：{body}"
        );
    }

    // 无鉴权信任态：放行（同 users 族管理门口径——本地单机是信任边界）
    let noauth = noauth_router(&lt);
    let (s, body) = json_req(&noauth, "POST", "/api/users/u1/purge", None, "").await;
    assert_eq!(s, StatusCode::OK, "无鉴权信任态放行：{body}");
    assert_eq!(body["memories"], 1, "空 body 缺省 memories 档：{body}");
}

/// memories 档行为 + 索引探针（T3 移交：≥2 条批量删 + 幂等重跑覆盖索引
/// 一致性——选幂等重跑形态断言并注明）+ T2 移交（feedback 事件 actor
/// 改写、payload 不动）。
#[tokio::test]
async fn purge_memories_tier_counts_index_probe_and_feedback_invariant() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let _u2 = create_user_token(&app, BOOTSTRAP, "u2").await;

    // u1 personal ×3（两条 active 带独有关键词供索引探针）+ 共享 + 他人
    let _a = seed_mem(
        &lt,
        "personal:u1",
        "capybara unique kw alpha",
        MemoryStatus::Active,
    )
    .await;
    let _b = seed_mem(
        &lt,
        "personal:u1",
        "narwhal unique kw beta",
        MemoryStatus::Active,
    )
    .await;
    let _c = seed_mem(&lt, "personal:u1", "conflict 行", MemoryStatus::Conflict).await;
    let team_id = seed_mem(
        &lt,
        "team:eng",
        "okapi team shared row",
        MemoryStatus::Active,
    )
    .await;
    let _other = seed_mem(
        &lt,
        "personal:u2",
        "kangaroo other user row",
        MemoryStatus::Active,
    )
    .await;
    let _t1 = seed_transcript(&lt, "u1", "s-u1", "u1 会话").await;
    let _t2 = seed_transcript(&lt, "u2", "s-u2", "u2 会话").await;

    // M89 快审 F1 回归前置：u1 挂实体 + 别名——purge 若漏清别名表会被
    // entity_aliases→entities(id) 的 FK 卡死整个事务（修复前此 purge 500）
    let alias_mem = seed_mem(
        &lt,
        "personal:u1",
        "实体溯源行 unique kw gamma",
        MemoryStatus::Active,
    )
    .await;
    let e_canon = lt
        .store
        .upsert_entity("pg", "personal:u1", None)
        .await
        .unwrap();
    let e_other = lt
        .store
        .upsert_entity("pgb", "personal:u1", None)
        .await
        .unwrap();
    lt.store
        .insert_relation(&e_canon, &e_other, "连接", &alias_mem, "personal:u1")
        .await
        .unwrap();
    lt.store
        .link_entity_alias(&e_canon, "postgresql", "personal:u1", "dream.entity")
        .await
        .unwrap();

    // T2 移交前置：u1 对**幸存共享记忆**落一条 feedback 事件（采集面已
    // 退役——直写底账播种；actor = human:u1 供匿名化改写断言）
    lt.store
        .append_event(&NewEvent {
            kind: lingtai_memory::events::EVENT_MEMORY_FEEDBACK.into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({
                "memory_id": team_id, "signal": "adopted"
            }),
        })
        .await
        .unwrap();

    // 索引探针前置：purge 前能搜到（sqlite+tantivy 形态）
    let (_, pre_a) = json_req(&app, "GET", "/api/search?q=capybara", Some(BOOTSTRAP), "").await;
    assert_eq!(
        pre_a["hits"].as_array().map(Vec::len),
        Some(1),
        "purge 前 u1 记忆可搜到"
    );
    let (_, pre_b) = json_req(&app, "GET", "/api/search?q=narwhal", Some(BOOTSTRAP), "").await;
    assert_eq!(pre_b["hits"].as_array().map(Vec::len), Some(1));

    // purge memories 档（缺省 body）
    let (s, counts) = json_req(&app, "POST", "/api/users/u1/purge", Some(BOOTSTRAP), "{}").await;
    assert_eq!(s, StatusCode::OK, "超管 purge 应 200：{counts}");
    // 十一键全在 + 关键计数（events_anonymized：user.created 的 payload 键
    // 判主改写 + memory.feedback 的 actor 改写 = 2；entity_aliases M89 增）
    for key in [
        "memories",
        "versions",
        "vectors",
        "edges",
        "entities",
        "entity_relations",
        "entity_aliases",
        "transcripts",
        "handoffs",
        "events_anonymized",
        "surviving_versions_anonymized",
    ] {
        assert!(counts[key].is_u64(), "counts 应含十一键 {key}：{counts}");
    }
    assert_eq!(
        counts["memories"], 4,
        "personal:u1 四行（含 conflict + 实体溯源行）：{counts}"
    );
    assert_eq!(counts["entities"], 2, "u1 实体两行（pg/pgb）：{counts}");
    assert_eq!(counts["entity_relations"], 1, "u1 三元组一条：{counts}");
    assert_eq!(
        counts["entity_aliases"], 1,
        "M89 F1：别名行一并清（不清会被 FK 卡死整个事务）：{counts}"
    );
    // 别名零残留：实体面 REST 查 u1 scope 的旧别名 → 404（双 miss）
    let (s_alias, _) = json_req(
        &app,
        "GET",
        "/api/graph/entities?seed=postgresql&scope=personal:u1",
        Some(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(s_alias, StatusCode::NOT_FOUND, "别名行零残留");
    assert_eq!(
        counts["transcripts"], 0,
        "memories 档不动 transcripts：{counts}"
    );
    assert_eq!(
        counts["events_anonymized"], 2,
        "user.created payload + feedback actor：{counts}"
    );

    // 残留断言：u1 personal 零残留；共享/他人不动（R-M56-5）；transcripts 不动
    let bundle = lt.store.export_user_data("u1").await.unwrap();
    assert!(bundle.memories.is_empty(), "u1 personal 零残留");
    assert_eq!(bundle.transcripts.len(), 1, "memories 档 transcripts 不动");
    assert!(
        lt.store.get_memory(&team_id).await.unwrap().is_some(),
        "共享记忆不动"
    );
    let u2b = lt.store.export_user_data("u2").await.unwrap();
    assert_eq!(u2b.memories.len(), 1, "他人 personal 不动");

    // 索引探针：purge 后 u1 两关键词均不命中（多 id 集批量删——T3 移交），
    // 他人记忆照旧命中
    let (_, post_a) = json_req(&app, "GET", "/api/search?q=capybara", Some(BOOTSTRAP), "").await;
    assert_eq!(
        post_a["hits"].as_array().map(Vec::len),
        Some(0),
        "purge 后索引不命中"
    );
    let (_, post_b) = json_req(&app, "GET", "/api/search?q=narwhal", Some(BOOTSTRAP), "").await;
    assert_eq!(post_b["hits"].as_array().map(Vec::len), Some(0));
    let (_, post_o) = json_req(&app, "GET", "/api/search?q=kangaroo", Some(BOOTSTRAP), "").await;
    assert_eq!(
        post_o["hits"].as_array().map(Vec::len),
        Some(1),
        "他人记忆照旧命中"
    );

    // T2 移交：匿名化只改写 feedback 事件 actor、payload.memory_id 保留
    //（事件幸存在共享记忆上——回读底账断言，聚合面已随反馈线退役）
    let fb_after = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_FEEDBACK, 10)
        .await
        .unwrap();
    assert_eq!(fb_after.len(), 1, "feedback 事件幸存：{fb_after:?}");
    assert!(
        fb_after[0].actor.starts_with("human:purged:"),
        "actor 应被匿名化改写：{}",
        fb_after[0].actor
    );
    assert_eq!(fb_after[0].payload["memory_id"], team_id);
    assert_eq!(fb_after[0].payload["signal"], "adopted");

    // 幂等重跑：200 全 0 + 索引一致性复验（T3 移交选定形态——重复 delete
    // 同空 id 集 no-op 由幂等重跑覆盖）
    let (s, counts2) = json_req(&app, "POST", "/api/users/u1/purge", Some(BOOTSTRAP), "{}").await;
    assert_eq!(s, StatusCode::OK);
    for key in [
        "memories",
        "versions",
        "vectors",
        "edges",
        "entities",
        "entity_relations",
        "transcripts",
        "handoffs",
        "events_anonymized",
        "surviving_versions_anonymized",
    ] {
        assert_eq!(counts2[key], 0, "幂等重跑全 0（{key}）：{counts2}");
    }
    let (_, recheck) = json_req(&app, "GET", "/api/search?q=capybara", Some(BOOTSTRAP), "").await;
    assert_eq!(
        recheck["hits"].as_array().map(Vec::len),
        Some(0),
        "重跑后索引仍干净"
    );
}

/// full 档增量：transcripts（owner 过滤）+ handoffs（from/to 双向）。
#[tokio::test]
async fn purge_full_tier_transcripts_and_handoffs() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let _u2 = create_user_token(&app, BOOTSTRAP, "u2").await;

    let _m = seed_mem(&lt, "personal:u1", "full 档记忆", MemoryStatus::Active).await;
    let _t1 = seed_transcript(&lt, "u1", "s-u1", "u1 会话").await;
    let _t2 = seed_transcript(&lt, "u2", "s-u2", "u2 会话").await;
    // u1 → u2 交接单（REST 建单：from 强制 = 请求者；note 四键对象形态）
    let (s, body) = json_req(
        &app,
        "POST",
        "/api/handoffs",
        Some(&u1),
        r#"{"to_user":"u2","note":{"state":"m56 full 档验单","decisions":[],"next_steps":[],"pitfalls":[]},"session_refs":[{"machine":"m56-box","session_id":"s-u1"}],"docs":[]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "建交接单应 201：{body}");
    let handoff_id = body["id"].as_str().unwrap().to_string();

    let (s, counts) = json_req(
        &app,
        "POST",
        "/api/users/u1/purge",
        Some(BOOTSTRAP),
        r#"{"scope":"full"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "full 档应 200：{counts}");
    assert_eq!(counts["memories"], 1, "{counts}");
    assert_eq!(counts["transcripts"], 1, "full 档清 owner=u1：{counts}");
    assert_eq!(counts["handoffs"], 1, "from/to 任一 = u1 即清：{counts}");

    // 残留：u1 transcripts 清空、u2 不动；交接单下钻 404
    let b1 = lt.store.export_user_data("u1").await.unwrap();
    assert!(b1.memories.is_empty() && b1.transcripts.is_empty());
    let b2 = lt.store.export_user_data("u2").await.unwrap();
    assert_eq!(b2.transcripts.len(), 1, "他人 transcripts 不动");
    let (s, _) = json_req(
        &app,
        "GET",
        &format!("/api/handoffs/{handoff_id}"),
        Some(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "被抹除交接单下钻 404");
}

// ---- e2e：真 serve 起（tests/serve.rs spawn_run_serve 惯例）----

/// 真 `run(cfg)` 起服（随机端口 + sqlite 临时目录 + bootstrap token 鉴权），
/// 就绪探测同源（/api/index 轮询 + 快败通道）。
async fn spawn_serve(dir: DataDir) -> (String, DataDir) {
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let mut cfg = ServeConfig::default();
    cfg.server.bind = format!("127.0.0.1:{port}");
    cfg.storage.data_dir = dir.path().display().to_string();
    cfg.server.auth_token = Some(BOOTSTRAP.into());
    let (err_tx, mut err_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let res = run(cfg).await;
        let _ = err_tx.send(res.map(|()| String::new()).map_err(|e| e.to_string()));
    });
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    for _ in 0..100 {
        if let Ok(r) = client
            .get(format!("{base}/api/index"))
            .header("authorization", format!("Bearer {BOOTSTRAP}"))
            .send()
            .await
            && r.status().as_u16() == 200
        {
            return (base, dir);
        }
        if let Ok(msg) = err_rx.try_recv() {
            panic!("run() 提前退出（未就绪即返回）：{msg:?}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("serve 20s 内未就绪：{base}");
}

/// e2e 全链：多用户装配 → 落数据 → 超管 export 核对 → purge full →
/// 404 复验 / 残留断言 / tombstone 在场。
#[tokio::test]
async fn real_serve_export_then_purge_full_e2e() {
    let (base, dir) = spawn_serve(DataDir::new()).await;
    let client = reqwest::Client::new();
    let auth = |t: &str| ("authorization", format!("Bearer {t}"));

    // 建号 u1（bootstrap 生产链路，token 一次性可见）
    let resp = client
        .post(format!("{base}/api/users"))
        .header(auth(BOOTSTRAP).0, auth(BOOTSTRAP).1)
        .json(&serde_json::json!({"username": "u1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let u1 = resp.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // u1 落数据：两条记忆（REST add，无 scope → personal:u1）+ 一条转录
    let mut ids = Vec::new();
    for body in ["e2e capybara row one", "e2e narwhal row two"] {
        let resp = client
            .post(format!("{base}/api/memories"))
            .header(auth(&u1).0, auth(&u1).1)
            .json(&serde_json::json!({"type": "episodic", "body": body}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 201, "u1 建记忆应 201");
        ids.push(
            resp.json::<serde_json::Value>().await.unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    let resp = client
        .post(format!("{base}/api/capture"))
        .header(auth(&u1).0, auth(&u1).1)
        .json(&serde_json::json!({
            "kind": "transcript",
            "payload": {
                "machine": "e2e-box", "project": "lingtai",
                "session_id": "s-e2e", "agent": "claude-code",
                "content": "e2e 会话原文"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 204, "u1 捕获转录应 204");

    // 超管 export 核对内容（jsonl）
    let resp = client
        .get(format!("{base}/api/users/u1/export"))
        .header(auth(BOOTSTRAP).0, auth(BOOTSTRAP).1)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default(),
        "application/x-ndjson"
    );
    assert_eq!(
        resp.headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default(),
        "attachment; filename=\"lingtai-export-u1.jsonl\""
    );
    let text = resp.text().await.unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "meta 1 + memory 2 + transcript 1");
    let meta: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(meta["kind"], "export.meta");
    assert_eq!(meta["counts"]["memories"], 2);
    assert_eq!(meta["counts"]["transcripts"], 1);
    assert!(text.contains("e2e capybara row one"));
    assert!(text.contains("e2e 会话原文"));

    // purge full（超管）
    let resp = client
        .post(format!("{base}/api/users/u1/purge"))
        .header(auth(BOOTSTRAP).0, auth(BOOTSTRAP).1)
        .json(&serde_json::json!({"scope": "full"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let counts = resp.json::<serde_json::Value>().await.unwrap();
    assert_eq!(counts["memories"], 2, "{counts}");
    assert_eq!(counts["transcripts"], 1, "{counts}");

    // 404 复验：原导出的记忆 id 下钻 404
    for id in &ids {
        let resp = client
            .get(format!("{base}/api/memories/{id}"))
            .header(auth(BOOTSTRAP).0, auth(BOOTSTRAP).1)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 404, "purge 后记忆下钻 404");
    }
    // 残留：检索不命中 + transcripts owner=u1 空
    let resp = client
        .get(format!("{base}/api/search?q=capybara"))
        .header(auth(BOOTSTRAP).0, auth(BOOTSTRAP).1)
        .send()
        .await
        .unwrap();
    let hits = resp.json::<serde_json::Value>().await.unwrap();
    assert_eq!(
        hits["hits"].as_array().map(Vec::len),
        Some(0),
        "索引探针不命中"
    );
    let resp = client
        .get(format!("{base}/api/transcripts?owner=u1"))
        .header(auth(BOOTSTRAP).0, auth(BOOTSTRAP).1)
        .send()
        .await
        .unwrap();
    let rows = resp.json::<serde_json::Value>().await.unwrap();
    assert_eq!(
        rows.as_array().map(Vec::len),
        Some(0),
        "transcripts 残留为零"
    );
    // 导出退化：用户行仍在（R-M56-8 purge 与删号正交）→ 200 空计数
    let resp = client
        .get(format!("{base}/api/users/u1/export"))
        .header(auth(BOOTSTRAP).0, auth(BOOTSTRAP).1)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "purge 不删号——导出仍可达");
    let meta: serde_json::Value =
        serde_json::from_str(resp.text().await.unwrap().lines().next().unwrap()).unwrap();
    assert_eq!(meta["counts"]["memories"], 0);

    // tombstone 在场（直查 events 表——actor=操作超管、counts 与响应一致）
    let conn = rusqlite::Connection::open_with_flags(
        dir.path().join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let (actor, payload): (String, String) = conn
        .query_row(
            "SELECT actor, payload FROM events WHERE kind = 'user.purged'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        actor, "human:default",
        "tombstone actor = 操作超管（bootstrap）"
    );
    let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["scope"], "full");
    assert_eq!(
        payload["username_purged"], "human:purged:bb82030d",
        "sha256(\"u1\")[..8] 硬编码锁形态（T2 同源）"
    );
    assert_eq!(payload["counts"]["memories"], 2);
    assert_eq!(payload["counts"]["transcripts"], 1);
}

// ---- M91 T6（R-M91-4，控制器裁定扩展 2）：full 档段索引/段向量清理联动 ----

/// 直查底账段向量总行数（残留探针——serve.rs `count()` 同款只读连接形态）。
fn transcript_vec_total(data_dir: &Path) -> i64 {
    let conn = rusqlite::Connection::open_with_flags(
        data_dir.join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    conn.query_row("SELECT COUNT(*) FROM transcript_vec", [], |r| r.get(0))
        .unwrap()
}

/// GDPR full 档零残留（控制器裁定 T1 审查 Important-1 收口）：u1 经
/// POST /api/transcripts 落段（capture 联动进段索引 + 段向量行——embedder
/// 挂任意内容 mock）→ 超管 purge full → 段行/段向量行/tantivy 段文档
/// **三面零残留**；u2 对照段三面全留（无过度删除）。Memories 档联动
/// 缺席（R-M56-3 transcripts 不动）由 counts 面（transcripts=2）锚定。
#[tokio::test]
async fn purge_full_cleans_transcript_vectors_and_segment_index() {
    use lingtai_llm::EmbedCfg;
    use lingtai_search::vector::Embedder;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    // 任意内容恒应答 1024 维（DEFAULT_DIMS）常量向量——capture 联动落段
    // 向量行（无 embedder 则向量面无从播种，残留断言失去对象）
    let embed_server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": vec![0.6f32; 1024]}]
        })))
        .mount(&embed_server)
        .await;
    lt.set_embedder(Some(
        Embedder::new(&EmbedCfg {
            base_url: embed_server.uri(),
            model: "test-embed-model".into(),
            api_key: None,
            dims: None,
            query_prefix: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));

    let u1 = create_user_token(&app, BOOTSTRAP, "u1").await;
    let u2 = create_user_token(&app, BOOTSTRAP, "u2").await;
    // u1 两段 + u2 对照段（经本任务端点落库——索引联动生产路径）
    for (tok, sess, content) in [
        (&u1, "s-u1-a", "u1 讨论蓝绿发布的执行细节"),
        (&u1, "s-u1-b", "u1 记录金丝雀发布策略"),
        (&u2, "s-u2", "u2 也在讨论蓝绿发布"),
    ] {
        let (s, body) = json_req(
            &app,
            "POST",
            "/api/transcripts",
            Some(tok),
            &format!(
                r#"{{"machine":"mac1","project":"p","session_id":"{sess}","agent":"claude-code","content":"{content}"}}"#
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "段直写应 200：{body}");
    }
    // 前置锚定：段索引/段向量行已入场（owner 域内检索命中 + 底账 3 行）
    assert_eq!(
        lt.search
            .transcript_index_search("蓝绿", "u1", 5)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        lt.search
            .transcript_index_search("蓝绿", "u2", 5)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(transcript_vec_total(dir.path()), 3);

    // 超管 full 抹除
    let (s, counts) = json_req(
        &app,
        "POST",
        "/api/users/u1/purge",
        Some(BOOTSTRAP),
        r#"{"scope":"full"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{counts}");
    assert_eq!(counts["transcripts"], 2, "u1 两段计入：{counts}");

    // 零残留三断言（段行 / 段向量行 / tantivy 段文档）+ u2 对照全留
    let (s, body) = json_req(
        &app,
        "GET",
        "/api/transcripts?owner=u1",
        Some(BOOTSTRAP),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        body.as_array().map(Vec::len),
        Some(0),
        "u1 段行全清：{body}"
    );
    assert_eq!(
        transcript_vec_total(dir.path()),
        1,
        "u1 段向量行全清、u2 留驻"
    );
    assert!(
        lt.search
            .transcript_index_search("蓝绿", "u1", 5)
            .unwrap()
            .is_empty(),
        "u1 tantivy 段文档全清"
    );
    assert_eq!(
        lt.search
            .transcript_index_search("蓝绿", "u2", 5)
            .unwrap()
            .len(),
        1,
        "u2 段文档留驻（无过度删除）"
    );
}
