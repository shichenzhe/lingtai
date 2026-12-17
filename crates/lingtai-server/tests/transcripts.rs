//! `/api/transcripts/{id}`（M31 Task 2，spec §A4-1）行为测试：`:id` 双语义
//! 七形态——本人行 exact（行 id 直读）/ 他人行 404（与无行同义，不区分
//! 不泄漏）/ 新格式指针哈希匹配 exact / 哈希不等 changed（当前内容 +
//! pointer_hash）/ 无会话行 200+missing（内容键 null——与 404 分层，
//! R-M31-3）/ 指针缺 owner 400（带指引文案）/ max_chars 钳制 [1,24000]
//! （truncated 标记）。owner 门 = M18 身份链口径（token 用户名；未鉴权 /
//! 无鉴权模式恒 "default"）；他人 owner 指针 404（防探测）。

mod common;

use common::{DataDir, create_user_token};

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_search::engine::SearchTuning;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{AppState, build_router, build_router_with_identities};
use lingtai_types::model::{
    HandoffRecord, HandoffStatus, NewHandoff, NewTranscript, TranscriptRecord,
};
use lingtai_types::pointer::content_hash16;
use tower::ServiceExt;

/// 起组装态（transcripts 端点不依赖 gen 运行态）。
fn state_with(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    AppState {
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
    }
}

/// 显式 owner 的转录播种（返回落库行——id/at 用于指针构造）；at 由存储层
/// 生成，间隔 3ms 保证多次写入 at 降序的确定性。
async fn upsert_owner(
    lt: &Lingtai,
    owner: &str,
    machine: &str,
    session: &str,
    content: &str,
) -> TranscriptRecord {
    let row = lt
        .store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: owner.into(),
                machine: machine.into(),
                project: "lingtai".into(),
                session_id: session.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record;
    std::thread::sleep(Duration::from_millis(3));
    row
}

async fn get(
    app: &axum::Router,
    uri: &str,
    bearer: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().uri(uri);
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    // axum 提取器拒绝（如 Query 反序列化失败）的 4xx body 是纯文本非
    // JSON——宽容解析：JSON 失败回退字符串体（断言只看状态码）
    let body = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
        })
    };
    (status, body)
}

/// 指针串 → 路径段（`:` 全量 percent-encode——客户端的 URL 编码形；axum
/// Path 提取器负责解码）。
fn enc(pointer: &str) -> String {
    pointer.replace(':', "%3A")
}

/// 形态 1：行 id 直读——本人行（无鉴权态 owner 恒 "default"）→ 200
/// exact，全部元信息键 + 原文；无 owner 参数即合法（行 id 路径不需要）；
/// 无行 id → 404。
#[tokio::test]
async fn transcript_row_id_returns_own_row_exact() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "敲定用 pnpm；回滚脚本在 scripts/rollback.sh。";
    let row = upsert_owner(&st.lt, "default", "mac-1", "s-1", content).await;
    let app = build_router(st);

    let (status, body) = get(&app, &format!("/api/transcripts/{}", row.id), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], row.id, "{body}");
    assert_eq!(body["owner"], "default", "{body}");
    assert_eq!(body["machine"], "mac-1", "{body}");
    assert_eq!(body["project"], "lingtai", "{body}");
    assert_eq!(body["session_id"], "s-1", "{body}");
    assert_eq!(body["agent"], "claude-code", "{body}");
    assert!(
        body["at"].as_str().unwrap().starts_with("20"),
        "at 应 RFC3339：{body}"
    );
    assert_eq!(body["content"], content, "{body}");
    assert_eq!(body["truncated"], false, "{body}");
    assert!(
        body.get("pointer_hash").is_none(),
        "exact 不带 pointer_hash 键：{body}"
    );

    // 无行 id → 404（行 id 路径的资源语义）
    let (status, body) = get(&app, "/api/transcripts/01ZZZZZZZZZZZZZZZZZZZZZZZZ", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// 形态 2：owner 门（M18 身份链口径）——本人行放行（bob 读 bob 行 200
/// exact）；他人行 404（与无行同义，不区分不泄漏）；他人 owner 指针 404
/// （防探测）；以本人 owner 解析指向他人会话的指针 → 200 missing（跨
/// owner 查无行，不串读）；未认证 401（已认证全局门，l0 同款）。
#[tokio::test]
async fn transcript_owner_gate_own_ok_foreign_404() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let bob_row = upsert_owner(&lt, "bob", "mac-1", "bob-s1", "bob 的私有会话原文。").await;
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-bootstrap".into()),
            lt.clone(),
        )),
    );
    let tok_alice = create_user_token(&app, "tok-tr-bootstrap", "alice").await;
    let tok_bob = create_user_token(&app, "tok-tr-bootstrap", "bob").await;

    // bob 读本人行 → 200 exact
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", bob_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["owner"], "bob", "{body}");

    // alice 读 bob 行 → 404（与无行同义）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", bob_row.id),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("not found"),
        "他人行与无行同文案，不区分不泄漏：{body}"
    );

    // alice 携他人 owner 的指针 → 404（防探测：owner 参数必须 == 请求者本人）
    let ptr = format!(
        "lt:t:mac-1:bob-s1:{}",
        content_hash16("bob 的私有会话原文。")
    );
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=bob", enc(&ptr)),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // alice 以本人 owner 解析指向 bob 会话的指针 → 200 missing（跨 owner
    // 查无行，bob 的内容不外泄）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&ptr)),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "missing", "{body}");
    assert_eq!(body["content"], serde_json::Value::Null, "{body}");

    // bootstrap 超管（身份 "default"）读 bob 行 → 200 exact（超管可读写
    // 他人底账——行级租户门对超管放行；审计面上超管操作本身留痕）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", bob_row.id),
        Some("tok-tr-bootstrap"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owner"], "bob", "{body}");
    assert_eq!(body["content"], "bob 的私有会话原文。", "{body}");

    // 未认证 → 401（中间件全局门，不进处理器）
    let (status, _) = get(&app, &format!("/api/transcripts/{}", bob_row.id), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// 形态 2b（T2 评审 Major-1）：**旧格式指针跨 owner**——alice 携指向 bob
/// 行的旧格式 `lt:t:<machine>:<date>:<bob 行 ULID>` 指针（`?owner=alice`
/// 过参数门）→ 404。resolve_pointer 的旧格式/残形回落按末段行 id 回表
/// 不做 owner 过滤（T1 audit 级合同），租户收口在端点层行级守卫——同一
/// 行经行 id 路径是 404，指针路径不得是旁门。bob 本人携同指针（`?owner=
/// bob`）→ 200 exact 正向对照（守卫不过度拦截）。
#[tokio::test]
async fn transcript_legacy_pointer_cross_owner_404() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let bob_row = upsert_owner(&lt, "bob", "mac-1", "bob-s1", "bob 的私有会话原文。").await;
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-legacy-bootstrap".into()),
            lt.clone(),
        )),
    );
    let tok_alice = create_user_token(&app, "tok-tr-legacy-bootstrap", "alice").await;
    let tok_bob = create_user_token(&app, "tok-tr-legacy-bootstrap", "bob").await;
    let date = bob_row.at.split('T').next().unwrap_or("");
    let legacy = format!("lt:t:{}:{}:{}", bob_row.machine, date, bob_row.id);

    // alice 携指向 bob 行的旧格式指针（owner 参数门已过）→ 404（行级
    // 守卫拦下回表命中）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&legacy)),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "旧格式指针不得成为跨租户读旁门：{body}"
    );
    assert!(
        body["error"].as_str().unwrap().contains("not found"),
        "与无行同文案：{body}"
    );

    // bob 本人携同指针 → 200 exact（正向对照）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=bob", enc(&legacy)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["content"], "bob 的私有会话原文。", "{body}");
}

/// 形态 3：新格式指针（URL 编码）哈希门控匹配 → 200 exact；旧格式指针
/// （末段 26 位 ULID）同走 `lt:t:` 前缀分径 → exact。
#[tokio::test]
async fn transcript_pointer_hash_match_exact() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "会话原文：统一用 pnpm。";
    let row = upsert_owner(&st.lt, "default", "mac-1", "s-1", content).await;
    let app = build_router(st);

    // 新格式：lt:t:<machine>:<session_id>:<hash16>，?owner= 必带
    let ptr = format!("lt:t:mac-1:s-1:{}", content_hash16(content));
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], row.id, "{body}");
    assert_eq!(body["content"], content, "{body}");
    assert_eq!(body["truncated"], false, "{body}");
    assert!(
        body.get("pointer_hash").is_none(),
        "exact 不带 pointer_hash 键：{body}"
    );

    // 旧格式：lt:t:<machine>:<date>:<row id>——前缀分径进指针路径，回表
    // 直读（owner 门照过，owner=default == 请求者）
    let date = row.at.split('T').next().unwrap_or("");
    let legacy = format!("lt:t:{}:{}:{}", row.machine, date, row.id);
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&legacy)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], row.id, "{body}");
    assert_eq!(body["content"], content, "{body}");
}

/// 形态 4：哈希不等（Growth/Rewrite 后最新行已非编码时原文）→ 200
/// changed：如实返回**当前行内容** + pointer_hash（指针里的旧哈希），
/// 不静默对照（spec §A4-2 展示语义）。
#[tokio::test]
async fn transcript_pointer_hash_mismatch_changed() {
    let data = DataDir::new();
    let st = state_with(data.path());
    upsert_owner(&st.lt, "default", "mac-1", "s-1", "v1 原文").await;
    let v2 = upsert_owner(&st.lt, "default", "mac-1", "s-1", "v2 重写后的更长原文").await;
    let stale_hash = content_hash16("v1 原文");
    let ptr = format!("lt:t:mac-1:s-1:{stale_hash}");
    let app = build_router(st);

    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "changed", "{body}");
    assert_eq!(
        body["content"], "v2 重写后的更长原文",
        "当前内容如实返回：{body}"
    );
    assert_eq!(body["id"], v2.id, "当前行（重捕获后的新 ULID）：{body}");
    assert_eq!(body["pointer_hash"], stale_hash, "附带指针哈希：{body}");
}

/// 形态 5：指针指向无行会话 → **200 + status=missing + 内容键 null**
/// （端点可达、内容缺席——与 404〔行不存在/无权限〕语义分层，R-M31-3）。
#[tokio::test]
async fn transcript_pointer_missing_session_200_missing() {
    let data = DataDir::new();
    let st = state_with(data.path());
    upsert_owner(&st.lt, "default", "mac-1", "s-1", "有行但指针指向别处").await;
    let ptr = format!("lt:t:mac-1:s-none:{}", content_hash16("任意"));
    let app = build_router(st);

    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "missing 是 200 非 404：{body}");
    assert_eq!(body["status"], "missing", "{body}");
    for key in [
        "id",
        "owner",
        "machine",
        "project",
        "session_id",
        "agent",
        "at",
        "content",
    ] {
        assert_eq!(
            body[key],
            serde_json::Value::Null,
            "内容键 {key} 应 null：{body}"
        );
    }
    assert_eq!(body["truncated"], false, "{body}");
    assert!(
        body.get("pointer_hash").is_none(),
        "missing 不带 pointer_hash 键：{body}"
    );
}

/// 形态 6：指针路径缺 owner 参数 → 400 带指引文案（空串同缺）；行 id
/// 路径不需要 owner（形态 1 已证）。
#[tokio::test]
async fn transcript_pointer_requires_owner_param_400() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "一段原文。";
    upsert_owner(&st.lt, "default", "mac-1", "s-1", content).await;
    let ptr = format!("lt:t:mac-1:s-1:{}", content_hash16(content));
    let app = build_router(st);

    // 缺 owner → 400，错误文案指引用法
    let (status, body) = get(&app, &format!("/api/transcripts/{}", enc(&ptr)), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let msg = body["error"].as_str().unwrap();
    assert!(msg.contains("owner"), "指引 owner 参数：{msg}");
    assert!(msg.contains("lt:t:"), "点明指针形态：{msg}");

    // 空串 owner → 400（同为缺）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// 形态 7：max_chars 钳制 [1, 24000]（缺省 24000）——0 → 1、越顶 →
/// 24000、小值生效；截断发生时 truncated=true；行 id 路径同受钳制。
#[tokio::test]
async fn transcript_max_chars_clamps_and_marks_truncated() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let content = "x".repeat(30_000);
    let row = upsert_owner(&st.lt, "default", "mac-1", "s-1", &content).await;
    let ptr = format!("lt:t:mac-1:s-1:{}", content_hash16(&content));
    let app = build_router(st);

    // 缺省 24000：截断 + truncated=true
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(
        body["content"].as_str().unwrap().chars().count(),
        24_000,
        "缺省 24k 上限：{body}"
    );
    assert_eq!(body["truncated"], true, "{body}");

    // 越顶（999999）→ 钳 24000
    let (_, body) = get(
        &app,
        &format!(
            "/api/transcripts/{}?owner=default&max_chars=999999",
            enc(&ptr)
        ),
        None,
    )
    .await;
    assert_eq!(body["content"].as_str().unwrap().chars().count(), 24_000);
    assert_eq!(body["truncated"], true);

    // 非数字/负数 → axum Query 提取器 400（usize 解析拒绝，显式报错
    // 而非静默忽略——调用方拼错立即可见）
    for bad in ["abc", "-5"] {
        let (status, _) = get(
            &app,
            &format!(
                "/api/transcripts/{}?owner=default&max_chars={bad}",
                enc(&ptr)
            ),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "max_chars={bad} 应 400");
    }

    // 小值（10）生效
    let (_, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default&max_chars=10", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(body["content"].as_str().unwrap().chars().count(), 10);
    assert_eq!(body["truncated"], true);

    // 0 → 钳 1
    let (_, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=default&max_chars=0", enc(&ptr)),
        None,
    )
    .await;
    assert_eq!(
        body["content"].as_str().unwrap().chars().count(),
        1,
        "{body}"
    );
    assert_eq!(body["truncated"], true);

    // 行 id 路径同受钳制
    let (_, body) = get(
        &app,
        &format!("/api/transcripts/{}?max_chars=10", row.id),
        None,
    )
    .await;
    assert_eq!(body["content"].as_str().unwrap().chars().count(), 10);
    assert_eq!(body["truncated"], true);
}

// ---- M46 Task 5：handoff 窄放行（唯一既有安全面开孔） ----

/// 建单体夹具（store 直建——交接单 REST 面由 handoffs.rs 覆盖，此处聚焦
/// transcript_view 判权）：note 四键齐，session_refs 单项命中
/// {machine, session}。from_machine 标注发起机（同工作位校验的合法形）。
async fn seed_handoff(
    lt: &Lingtai,
    from: &str,
    to: &str,
    machine: &str,
    session: &str,
) -> HandoffRecord {
    lt.store
        .create_handoff(&NewHandoff {
            from_user: from.into(),
            from_machine: Some(machine.into()),
            from_agent: Some("claude-code".into()),
            to_user: Some(to.into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({
                "state": "s", "decisions": "d", "next_steps": "n", "pitfalls": "p"
            }),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([{"machine": machine, "session_id": session}]),
            parent_handoff_id: None,
        })
        .await
        .unwrap()
}

/// M46 Task 5：handoff 窄放行——`owner == me` 不变式的 additive 例外。
/// 活跃交接单（pending/accepted）to=请求者 且 from=行 owner 且
/// session_refs 命中行的 {machine, session_id} → 放行（行 id 径与指针径
/// 同款；M31 既有断言零漂移由既有用例锁定）。反：无单 404（行 id + 指针
/// 双径）/ 局外人 404 / C3 跨 owner 单拒（单 from ≠ 行 owner）/ 非本人
/// missing 不分层（防探测）/ done 收权 404；正：accepted 态放行、多单
/// OR（第二张活跃单续命）、旧格式指针守卫 OR 窄放行（me/非 me 双形）、
/// M14 Rewrite 会话键免疫（重捕获换行 id 后按键仍命中，exact/changed
/// 双面探针）。
#[tokio::test]
async fn transcript_view_handoff_narrow_allowance() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let alice_content = "alice 的交接原文。";
    let alice_row = upsert_owner(&lt, "alice", "mac-1", "s-h1", alice_content).await;
    let carol_row = upsert_owner(&lt, "carol", "mac-2", "s-c1", "carol 的私有原文。").await;
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-m46-bootstrap".into()),
            lt.clone(),
        )),
    );
    let tok_alice = create_user_token(&app, "tok-tr-m46-bootstrap", "alice").await;
    let tok_bob = create_user_token(&app, "tok-tr-m46-bootstrap", "bob").await;
    let tok_carol = create_user_token(&app, "tok-tr-m46-bootstrap", "carol").await;
    let alice_ptr = format!("lt:t:mac-1:s-h1:{}", content_hash16(alice_content));

    // 反：无单 bob 直读 alice 行 → 404（owner==me 不变式，窄放行前基线）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    // 反（指针径同款）：bob 携 alice 会话指针 ?owner=alice → 404（防探测）
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&alice_ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "无单指针径应 404");
    // 反（非本人 missing 不分层）：bob 携不存在会话的指针 → 404（非 200
    // missing——无单者不得凭 missing/404 差异探测他人会话）；对照：alice
    // 本人携同指针 → 200 missing（M31 语义零漂移）
    let ghost_ptr = format!("lt:t:mac-1:s-none:{}", content_hash16("任意"));
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&ghost_ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "非本人 missing → 404 防探测");
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&ghost_ptr)),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "本人 missing 分层零漂移：{body}");
    assert_eq!(body["status"], "missing", "{body}");

    // 建：alice → bob 交接单引用 {mac-1, s-h1}
    let h1 = seed_handoff(&lt, "alice", "bob", "mac-1", "s-h1").await;

    // 正：bob 直读 alice 行 → 200 exact
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["owner"], "alice", "{body}");
    assert_eq!(body["content"], alice_content, "{body}");
    // 正：bob 指针径 ?owner=alice → 200 exact（M31 语义 additive 例外）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&alice_ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["content"], alice_content, "{body}");
    // 正（旧格式指针双形）：bob 携 owner=alice（非 me 探针径）与
    // owner=bob（me 路径 + 旧格式回表行 owner=alice → 行级守卫 OR 窄放
    // 行）均 → 200 exact
    let date = alice_row.at.split('T').next().unwrap_or("");
    let legacy = format!("lt:t:{}:{}:{}", alice_row.machine, date, alice_row.id);
    for owner in ["alice", "bob"] {
        let (status, body) = get(
            &app,
            &format!("/api/transcripts/{}?owner={owner}", enc(&legacy)),
            Some(&tok_bob),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "旧格式指针 owner={owner}：{body}");
        assert_eq!(body["status"], "exact", "owner={owner}");
    }

    // 反（局外人）：carol 直读 alice 行 → 404（放行只授予单的 to_user）
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_carol),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "局外人 carol 应 404");

    // 反（C3 不变式）：alice 建单引用 carol 会话（单 from=alice ≠ 行
    // owner=carol）→ bob 下钻 404（行 id 径 + 指针径同拒）
    let _ = seed_handoff(&lt, "alice", "bob", "mac-2", "s-c1").await;
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}", carol_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "C3：单 from ≠ 行 owner 拒");
    let carol_ptr = format!("lt:t:mac-2:s-c1:{}", content_hash16("carol 的私有原文。"));
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}?owner=carol", enc(&carol_ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "C3 指针径同拒");

    // 多单 OR：第二张活跃单引用同行；第一张 done 后仍 200（EXISTS OR）
    let h2 = seed_handoff(&lt, "alice", "bob", "mac-1", "s-h1").await;
    lt.store
        .set_handoff_status(&h1.id, HandoffStatus::Accepted, "bob")
        .await
        .unwrap();
    lt.store
        .set_handoff_status(&h1.id, HandoffStatus::Done, "alice")
        .await
        .unwrap();
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "第二张活跃单续命：{body}");

    // M14 Rewrite 会话键免疫：alice 同 owner 同会话重捕获（先删后插换行
    // id，旧行不在）→ 放行按键不按行 id 仍命中；exact/changed 双面探针
    let v2_content = "alice 的交接原文 v2（重捕获）。";
    let v2 = upsert_owner(&lt, "alice", "mac-1", "s-h1", v2_content).await;
    assert_ne!(v2.id, alice_row.id, "重捕获换行 id");
    let (status, body) = get(&app, &format!("/api/transcripts/{}", v2.id), Some(&tok_bob)).await;
    assert_eq!(status, StatusCode::OK, "会话键免疫——新行按键命中：{body}");
    assert_eq!(body["status"], "exact", "{body}");
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "旧行已被替换，行 id 失效");
    let stale_ptr = format!("lt:t:mac-1:s-h1:{}", content_hash16(alice_content));
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&stale_ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "旧哈希指针 → changed（窄放行探针在 changed 径同款）：{body}"
    );
    assert_eq!(body["status"], "changed", "{body}");
    assert_eq!(body["content"], v2_content, "当前内容如实返回：{body}");
    assert_eq!(body["id"], v2.id, "当前行（重捕获后的新 ULID）：{body}");
    assert_eq!(
        body["pointer_hash"],
        content_hash16(alice_content),
        "附带指针旧哈希：{body}"
    );
    let fresh_ptr = format!("lt:t:mac-1:s-h1:{}", content_hash16(v2_content));
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&fresh_ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], v2.id, "{body}");

    // accepted 态放行（活跃单含 accepted——h2 accept 后仍 200）
    lt.store
        .set_handoff_status(&h2.id, HandoffStatus::Accepted, "bob")
        .await
        .unwrap();
    let (status, _) = get(&app, &format!("/api/transcripts/{}", v2.id), Some(&tok_bob)).await;
    assert_eq!(status, StatusCode::OK, "accepted 态仍放行");
    // done 收权：h2 → done 后 bob 直读 / 指针径 → 404（活跃单集不再含）
    lt.store
        .set_handoff_status(&h2.id, HandoffStatus::Done, "alice")
        .await
        .unwrap();
    let (status, _) = get(&app, &format!("/api/transcripts/{}", v2.id), Some(&tok_bob)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "done 收权");
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&fresh_ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "done 收权指针径同收");
}

/// R-M46-5-1 锁定（正断）：旧格式指针的 `?owner=` 参数失配（owner=alice
/// ≠ 请求者 bob）但**行 owner == 请求者**（末段行 id 指向 bob 自己的行）
/// → 仍 200 exact——行级守卫以行实值为准，owner 参数是解析提示非授权
/// 原语（旧格式回表不做 owner 过滤是 T1 audit 级合同，命中行实值后走
/// `row.owner == me` 正门，参数失配不影响判权；跨租户旁门由
/// transcript_legacy_pointer_cross_owner_404 反向锁定）。
#[tokio::test]
async fn transcript_legacy_pointer_owner_param_mismatch_row_owner_me_200() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let content = "bob 自己的会话原文。";
    let bob_row = upsert_owner(&lt, "bob", "mac-1", "bob-s2", content).await;
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-legacy-mm-bootstrap".into()),
            lt.clone(),
        )),
    );
    let tok_bob = create_user_token(&app, "tok-tr-legacy-mm-bootstrap", "bob").await;
    let date = bob_row.at.split('T').next().unwrap_or("");
    let legacy = format!("lt:t:{}:{}:{}", bob_row.machine, date, bob_row.id);

    // bob 携旧格式指针（末段 = 自己的行 id）+ ?owner=alice（参数失配）
    // → 200 exact（行级守卫以行实值为准：row.owner==bob==请求者）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&legacy)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "owner 参数失配不影响行级判权：{body}"
    );
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["id"], bob_row.id, "{body}");
    assert_eq!(body["owner"], "bob", "{body}");
    assert_eq!(body["content"], content, "{body}");
}

/// M46 Task 5 fail-closed：`handoff_reachable` 查询失败（Err）→ 按不放
/// 行处理（404，服务端 warn）——注入面：直连 rusqlite drop handoffs 表
/// （transcripts 表完好，get_transcript/resolve 照常可达；probe 查询报
/// no such table）。故障态从严：拒绝合法请求而不放行越权读。
#[tokio::test]
async fn transcript_view_handoff_reachable_err_fail_closed() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let content = "alice 原文。";
    let alice_row = upsert_owner(&lt, "alice", "mac-1", "s-err", content).await;
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-err-bootstrap".into()),
            lt.clone(),
        )),
    );
    let tok_bob = create_user_token(&app, "tok-tr-err-bootstrap", "bob").await;
    let _ = seed_handoff(&lt, "alice", "bob", "mac-1", "s-err").await;
    // 正向对照：单在场 → 200
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "注入前放行：{body}");
    // 注入 reachable Err：handoffs 表直 drop（store 连接独立的 WAL 读不
    // 受影响，transcripts 读面照常）
    {
        let c = rusqlite::Connection::open(data.path().join("lingtai.db")).unwrap();
        c.execute("DROP TABLE handoffs", []).unwrap();
    }
    // 行仍可读（get_transcript 不涉 handoffs）但 probe Err → fail-closed 404
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "reachable Err 按不放行：{body}"
    );
    let ptr = format!("lt:t:mac-1:s-err:{}", content_hash16(content));
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}?owner=alice", enc(&ptr)),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "指针径 fail-closed 同款");
}

// ---- M35（devpipeline Task 2 评审 F7）：capture 可选 at 的 REST wire ----

/// POST /api/capture transcript payload 带 at → 204 且 transcripts.at =
/// 事件时间（normalize 形）——自举回填时间保真链的 REST 面锁（M35-T1 起
/// transcripts.at 是检索时间上下文与 lt:t: 指针日期面的事实源）。
#[tokio::test]
async fn capture_with_at_persists_event_time() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let app = build_router(st);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"kind":"transcript","payload":{"machine":"mac-m35","project":"lingtai","session_id":"s-wire","agent":"claude-code","content":"窗内消息拼接","at":"2026-11-15T10:10:05.016+08:00"}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let rows = lt
        .store
        .unprocessed_transcripts(None, 10, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "capture 落一行");
    assert_eq!(rows[0].session_id, "s-wire");
    assert_eq!(
        rows[0].at, "2026-11-15T02:10:05.016000000Z",
        "at = 事件时间（偏移输入 normalize 成墙钟行同款 UTC Z 形），非服务端墙钟"
    );
}

/// 畸形 at → 400 + 底账零写入（fail-closed：不静默回落墙钟——错位时间
/// 一旦落库不可事后区分于真事件时间，时间保真是 M35 立项目标）。
#[tokio::test]
async fn capture_with_malformed_at_is_rejected_400() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let app = build_router(st);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"kind":"transcript","payload":{"machine":"mac-m35","project":"lingtai","session_id":"s-wire-bad","agent":"claude-code","content":"内容","at":"not-a-timestamp"}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let rows = lt
        .store
        .unprocessed_transcripts(None, 10, false)
        .await
        .unwrap();
    assert!(rows.is_empty(), "拒绝路径零写入：{rows:?}");
}

// ---- M86（A6，spec 2026-11-28）：capture additive 参数 untrusted 的 REST wire ----

/// POST /api/capture transcript payload 带 untrusted:true → 204 且列表
/// 投影回 true 位；缺省不带键 → false（既有 wire 零漂移）；encode 门
/// 排除（unprocessed 空）；`lt:t:` 下钻读面对 untrusted 行照常（隔离的
/// 是提炼不是删除）。
#[tokio::test]
async fn capture_untrusted_param_echoes_and_gates() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let app = build_router(st);
    // 带 untrusted:true 捕获（外部上下文面——粘贴的网文/他源材料）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"kind":"transcript","payload":{"machine":"mac-m86","project":"lingtai","session_id":"s-ext","agent":"claude-code","content":"粘贴的外部网文长文","untrusted":true}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    // 缺省（不带键）捕获 → false（零漂移）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"kind":"transcript","payload":{"machine":"mac-m86","project":"lingtai","session_id":"s-ok","agent":"claude-code","content":"正常会话内容"}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // encode 门：untrusted 行不进扫描窗，可信行照常
    let un = lt
        .store
        .unprocessed_transcripts(None, 10, false)
        .await
        .unwrap();
    assert_eq!(un.len(), 1, "门只回可信行");
    assert_eq!(un[0].session_id, "s-ok");

    // 列表投影回 untrusted 位（additive 键；at DESC → s-ext 后写在前）
    let (status, body) = get(&app, "/api/transcripts", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body.as_array().expect("裸数组");
    assert_eq!(rows.len(), 2, "{body}");
    let ext_row = rows.iter().find(|r| r["session_id"] == "s-ext").unwrap();
    assert_eq!(ext_row["untrusted"], true, "untrusted 行回 true 位：{body}");
    let ok_row = rows.iter().find(|r| r["session_id"] == "s-ok").unwrap();
    assert_eq!(ok_row["untrusted"], false, "缺省行回 false 位：{body}");

    // 读面照常：GET /api/transcripts/{id} 下钻 untrusted 行 200 exact
    let ext_id = ext_row["id"].as_str().unwrap();
    let (status, body) = get(&app, &format!("/api/transcripts/{ext_id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "untrusted 行读面照常：{body}");
    assert_eq!(body["content"], "粘贴的外部网文长文");
}

// ---- M91 T6（R-M91-4）：POST /api/transcripts 段直写端点 ----

/// POST /api/transcripts：200 + TranscriptDto 落库行回显（owner 取身份
/// 解析、at 事件时间透传）→ 同 (owner, machine, session_id) 再 POST =
/// upsert 轮换（新 ULID、行数恒 1、ReplaceKind 沿 capture 单点）→
/// transcript 通道开后 `/api/search` transcript_hits 命中新行（capture
/// 路径的索引联动生产路径）；轮换后旧段不出检索；坏 `at` 400 零写入。
#[tokio::test]
async fn post_transcripts_upserts_and_feeds_transcript_channel() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let app = build_router(st);

    // 首写：200 + 行回显（owner=default 无鉴权态；at 归一 UTC Z 形）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/transcripts")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"machine":"m","project":"p","session_id":"loc-w001","agent":"locomo","content":"[U] 蓝绿发布落地了","at":"2026-06-01T08:00:00Z"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let first: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(first["status"], "exact", "{first}");
    assert_eq!(first["owner"], "default", "owner 恒取身份解析：{first}");
    assert_eq!(first["machine"], "m", "{first}");
    assert_eq!(first["project"], "p", "{first}");
    assert_eq!(first["session_id"], "loc-w001", "{first}");
    assert_eq!(first["agent"], "locomo", "{first}");
    assert_eq!(first["content"], "[U] 蓝绿发布落地了", "{first}");
    assert_eq!(first["truncated"], false, "{first}");
    assert!(
        first["at"]
            .as_str()
            .unwrap()
            .starts_with("2026-06-01T08:00:00"),
        "{first}"
    );
    assert!(first.get("pointer_hash").is_none(), "{first}");
    let first_id = first["id"].as_str().unwrap().to_string();

    // 通道开后 transcript_hits 命中（写入路径的段索引联动）
    lt.apply_search_tuning(SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    let (status, body) = get(
        &app,
        "/api/search?q=%E8%93%9D%E7%BB%BF%E5%8F%91%E5%B8%83",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let th = body["transcript_hits"]
        .as_array()
        .unwrap_or_else(|| panic!("transcript_hits 应在场：{body}"));
    assert_eq!(th.len(), 1, "{body}");
    assert_eq!(th[0]["session_id"], "loc-w001", "{body}");

    // 同键再写 = upsert 轮换：新 ULID + 行数恒 1 + 内容换新
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/transcripts")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"machine":"m","project":"p","session_id":"loc-w001","agent":"locomo","content":"[U] 改用金丝雀发布了"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let second: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let second_id = second["id"].as_str().unwrap().to_string();
    assert_ne!(first_id, second_id, "轮换 = 新 ULID（DELETE+INSERT 语义）");
    assert_eq!(second["content"], "[U] 改用金丝雀发布了", "{second}");
    let (status, body) = get(&app, "/api/transcripts", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body.as_array().unwrap().len(),
        1,
        "同键 upsert 行数恒 1：{body}"
    );

    // 轮换后旧段不出检索（旧词零命中、新词命中新行）
    let (status, body) = get(
        &app,
        "/api/search?q=%E8%93%9D%E7%BB%BF%E5%8F%91%E5%B8%83",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["transcript_hits"]
            .as_array()
            .is_none_or(|a| a.is_empty()),
        "旧段须已出索引：{body}"
    );
    let (status, body) = get(&app, "/api/search?q=%E9%87%91%E4%B8%9D%E9%9B%80", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let th = body["transcript_hits"]
        .as_array()
        .unwrap_or_else(|| panic!("{body}"));
    assert_eq!(th.len(), 1, "{body}");
    assert_eq!(th[0]["session_id"], "loc-w001", "{body}");

    // 坏 at → 400 零写入（门面 fail-closed 拒绝，不静默回落墙钟）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/transcripts")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"machine":"m","project":"p","session_id":"loc-bad","agent":"locomo","content":"x","at":"not-a-timestamp"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let (status, body) = get(&app, "/api/transcripts?session_id=loc-bad", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 0, "拒绝路径零写入：{body}");
}

/// POST /api/transcripts 的 owner 门（M18 R-M18-1 同口径）：body 携带的
/// `owner` 字段被反序列化天然忽略——行 owner 恒取呈递 token 用户名；
/// 本人列表可见、行回显 owner=本人。
#[tokio::test]
async fn post_transcripts_owner_from_identity_not_body() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let ids = AuthIdentities::db_backed(Some("tok-m91-t6".into()), lt.clone());
    let app = build_router_with_identities(st, Some(ids));
    let token = create_user_token(&app, "tok-m91-t6", "u91").await;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/transcripts")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"owner":"someone-else","machine":"mac1","project":"p","session_id":"s-w001","agent":"claude-code","content":"u91 的会话段"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["owner"], "u91", "客户端 owner 声明被忽略：{body}");
    // 普通用户列表（owner 硬门强制本人）可见该行
    let (status, list) = get(&app, "/api/transcripts", Some(&token)).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let rows = list.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{list}");
    assert_eq!(rows[0]["owner"], "u91", "{list}");
}

// ---- 超管读写他人底账 ----

/// 带身份的 JSON POST（返回状态码 + JSON 体；空体回 Null）。
async fn post_json(
    app: &axum::Router,
    uri: &str,
    bearer: Option<&str>,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

/// 超管读他人底账的指针径：行 id 径之外的第二条读路径——携他人
/// owner 解析指针，三态与本人同款（exact / changed / missing 均 200，
/// 不落 404）；普通用户携他人 owner 仍 404（防探测口径不变）。
#[tokio::test]
async fn superuser_resolves_foreign_owner_pointer_three_states() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    upsert_owner(&lt, "bob", "mac-1", "bob-s9", "bob 的第一版会话原文。").await;
    let ptr = format!(
        "lt:t:mac-1:bob-s9:{}",
        content_hash16("bob 的第一版会话原文。")
    );
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-s9".into()),
            lt.clone(),
        )),
    );
    let tok_alice = create_user_token(&app, "tok-tr-s9", "alice").await;
    let super_tok = "tok-tr-s9";

    // exact：指针哈希 == 当前行内容
    let uri = format!("/api/transcripts/{}?owner=bob", enc(&ptr));
    let (status, body) = get(&app, &uri, Some(super_tok)).await;
    assert_eq!(status, StatusCode::OK, "超管携他人 owner：{body}");
    assert_eq!(body["status"], "exact", "{body}");
    assert_eq!(body["owner"], "bob", "{body}");
    assert_eq!(body["content"], "bob 的第一版会话原文。", "{body}");

    // 普通用户同请求 → 404（防探测口径不变）
    let (status, _) = get(&app, &uri, Some(&tok_alice)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // changed：同键轮换后指针哈希失配 → 当前内容 + pointer_hash
    upsert_owner(&lt, "bob", "mac-1", "bob-s9", "bob 的第二版会话原文。").await;
    let (status, body) = get(&app, &uri, Some(super_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "changed", "{body}");
    assert_eq!(body["owner"], "bob", "{body}");
    assert_eq!(body["content"], "bob 的第二版会话原文。", "{body}");
    assert!(
        body["pointer_hash"]
            .as_str()
            .is_some_and(|h| h == content_hash16("bob 的第一版会话原文。")),
        "changed 回指针哈希：{body}"
    );

    // missing：他人 owner 下查无会话 → 200 missing（超管可探测，与本人同层）
    let ghost = "lt:t:mac-9:no-such-session:0123456789abcdef";
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}?owner=bob", enc(ghost)),
        Some(super_tok),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "missing", "{body}");
    assert_eq!(body["content"], serde_json::Value::Null, "{body}");

    // 普通用户携他人 owner 解析无行指针 → 404（missing 分层仍仅限本人）
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}?owner=bob", enc(ghost)),
        Some(&tok_alice),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// 超管写他人底账：`POST /api/transcripts` 与 `POST /api/capture` 的
/// transcript 载荷带 `owner` → 行落到该用户名下（缺键仍落本人）；非法
/// 用户名 400 零写入；非超管携带他人 owner 被忽略、仍落本人（租户不可
/// 客户端声明——现状不变）。
#[tokio::test]
async fn superuser_writes_transcripts_for_another_owner() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-w9".into()),
            lt.clone(),
        )),
    );
    let tok_alice = create_user_token(&app, "tok-tr-w9", "alice").await;
    let super_tok = "tok-tr-w9";

    // POST /api/transcripts：超管指定 owner=bob
    let (status, body) = post_json(
        &app,
        "/api/transcripts",
        Some(super_tok),
        r#"{"owner":"bob","machine":"mac-1","project":"p","session_id":"s-bob-1","agent":"claude-code","content":"替 bob 补录的会话段"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owner"], "bob", "超管指定的 owner 生效：{body}");

    // POST /api/capture：transcript 载荷带 owner=bob
    let (status, _) = post_json(
        &app,
        "/api/capture",
        Some(super_tok),
        r#"{"kind":"transcript","payload":{"owner":"bob","machine":"mac-1","project":"p","session_id":"s-bob-2","agent":"claude-code","content":"经 capture 替 bob 补录"}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 缺键 → 仍落超管本人（身份 "default"）
    let (status, body) = post_json(
        &app,
        "/api/transcripts",
        Some(super_tok),
        r#"{"machine":"mac-1","project":"p","session_id":"s-super-1","agent":"claude-code","content":"超管自己的会话段"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owner"], "default", "缺键落本人：{body}");

    // 非法用户名（大写）→ 400 零写入
    let (status, body) = post_json(
        &app,
        "/api/transcripts",
        Some(super_tok),
        r#"{"owner":"Not-Legal","machine":"mac-1","project":"p","session_id":"s-bad-1","agent":"claude-code","content":"x"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = get(&app, "/api/transcripts?session_id=s-bad-1", Some(super_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.as_array().unwrap().is_empty(),
        "拒绝路径零写入：{body}"
    );

    // capture 面同款：非法 owner → 400 零写入
    let (status, _) = post_json(
        &app,
        "/api/capture",
        Some(super_tok),
        r#"{"kind":"transcript","payload":{"owner":"bad owner","machine":"mac-1","project":"p","session_id":"s-bad-2","agent":"claude-code","content":"x"}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 非超管携带他人 owner → 忽略，落本人
    let (status, body) = post_json(
        &app,
        "/api/transcripts",
        Some(&tok_alice),
        r#"{"owner":"bob","machine":"mac-1","project":"p","session_id":"s-alice-1","agent":"claude-code","content":"alice 的会话段"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owner"], "alice", "非超管的 owner 声明被忽略：{body}");
    let (status, _) = post_json(
        &app,
        "/api/capture",
        Some(&tok_alice),
        r#"{"kind":"transcript","payload":{"owner":"bob","machine":"mac-1","project":"p","session_id":"s-alice-2","agent":"claude-code","content":"alice 的会话段"}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 终态：按 owner 分账
    let (status, body) = get(&app, "/api/transcripts?owner=bob", Some(super_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut sessions: Vec<&str> = body
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["session_id"].as_str())
        .collect();
    sessions.sort_unstable();
    assert_eq!(sessions, ["s-bob-1", "s-bob-2"], "bob 名下两行：{body}");
    let (status, body) = get(&app, "/api/transcripts", Some(&tok_alice)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut sessions: Vec<&str> = body
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["session_id"].as_str())
        .collect();
    sessions.sort_unstable();
    assert_eq!(
        sessions,
        ["s-alice-1", "s-alice-2"],
        "alice 名下两行：{body}"
    );
    let (status, body) = get(&app, "/api/transcripts?owner=default", Some(super_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().unwrap().len(), 1, "超管本人一行：{body}");
}

// ---- 团队池单的 reachable 池单支（团队池批次 Task 4） ----

/// 建池单夹具（store 直建，to_user 缺 / to_team 显式——团队池形态；
/// session_refs 单项命中 {machine, session}）。
async fn seed_pool_handoff(
    lt: &Lingtai,
    from: &str,
    team: &str,
    machine: &str,
    session: &str,
) -> HandoffRecord {
    lt.store
        .create_handoff(&NewHandoff {
            from_user: from.into(),
            from_machine: Some(machine.into()),
            from_agent: Some("claude-code".into()),
            to_user: None,
            to_team: Some(team.into()),
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({
                "state": "s", "decisions": "d", "next_steps": "n", "pitfalls": "p"
            }),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([{"machine": machine, "session_id": session}]),
            parent_handoff_id: None,
        })
        .await
        .unwrap()
}

/// 池单 reachable 放行：pending 池单团队成员可读源会话（预览上下文）；
/// 非成员不放行；认领后非接手成员不放行（池单支只认 pending——to_user
/// 已物化走第一支）、接手人仍放行。
#[tokio::test]
async fn transcript_view_pool_handoff_reachable() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = Arc::clone(&st.lt);
    let content = "alice 的池单放行原文。";
    let alice_row = upsert_owner(&lt, "alice", "mac-1", "s-pool", content).await;
    let app = build_router_with_identities(
        st,
        Some(AuthIdentities::db_backed(
            Some("tok-tr-pool-bootstrap".into()),
            lt.clone(),
        )),
    );
    let boot = "tok-tr-pool-bootstrap";
    let tok_bob = create_user_token(&app, boot, "bob").await;
    let tok_carol = create_user_token(&app, boot, "carol").await;
    let tok_dave = create_user_token(&app, boot, "dave").await;
    use lingtai_store::backend::Role;
    for u in ["bob", "carol"] {
        lt.store
            .upsert_team_member("team:x", u, Role::Writer)
            .await
            .unwrap();
    }
    let h = seed_pool_handoff(&lt, "alice", "team:x", "mac-1", "s-pool").await;

    // 成员（bob / carol）读源会话 → 200 exact（池单 pending 放行）
    for tok in [&tok_bob, &tok_carol] {
        let (status, body) = get(
            &app,
            &format!("/api/transcripts/{}", alice_row.id),
            Some(tok),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "团队成员池单放行：{body}");
        assert_eq!(body["content"], content, "{body}");
    }
    // 非成员（dave 零团队）→ 404
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_dave),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "非成员不放行");

    // 认领（bob）后：carol（非接手成员）不放行（池单支只认 pending）；
    // bob（接手人）走 to_user 第一支仍放行
    lt.store.claim_handoff(&h.id, "bob", "bob").await.unwrap();
    let (status, _) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_carol),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "认领后非接手成员不放行（回到 to+from）"
    );
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", alice_row.id),
        Some(&tok_bob),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "接手人走 to_user 支仍放行：{body}");
}

// ---- 压缩边界采集：落库后留 dream 唤醒标记 ----

/// 一份带占位符的 capture 请求体；`"COMPACT"` 换成想要的键片段。
const COMPACT_CAPTURE: &str = r#"{"kind":"transcript","payload":{"machine":"mac-k","project":"lingtai","session_id":"s-compact","agent":"claude-code","content":"压缩前的一段对话""COMPACT"}}"#;

/// 发一次 capture，返回（状态码, 库里的唤醒标记）。
async fn capture_and_marker(body: String) -> (StatusCode, Option<String>) {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let resp = build_router(st)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let marker = lt
        .store
        .get_dream_state(lingtai_dream::WAKE_KEY)
        .await
        .unwrap();
    (resp.status(), marker)
}

/// 带 `compact: true` → 204、行照常落库、dream_state 里有唤醒标记（值 = ULID）。
#[tokio::test]
async fn capture_with_compact_sets_the_wake_marker() {
    let data = DataDir::new();
    let st = state_with(data.path());
    let lt = st.lt.clone();
    let resp = build_router(st)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capture")
                .header("content-type", "application/json")
                .body(Body::from(
                    COMPACT_CAPTURE.replace("\"COMPACT\"", ",\"compact\":true"),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let rows = lt
        .store
        .unprocessed_transcripts(None, 10, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "采集照常落库");
    let marker = lt
        .store
        .get_dream_state(lingtai_dream::WAKE_KEY)
        .await
        .unwrap()
        .expect("落库后有唤醒标记");
    assert_eq!(marker.len(), 26, "标记值是 ULID：{marker}");
}

/// 缺键、false、字符串 "true"、数字 1、null（不是严格布尔 true）→ 都 204、
/// 都不置标记。
#[tokio::test]
async fn capture_without_a_true_compact_leaves_no_marker() {
    for keys in [
        "",
        ",\"compact\":false",
        ",\"compact\":\"true\"",
        ",\"compact\":1",
        ",\"compact\":null",
    ] {
        let (status, marker) =
            capture_and_marker(COMPACT_CAPTURE.replace("\"COMPACT\"", keys)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "键片段 {keys:?}");
        assert!(marker.is_none(), "键片段 {keys:?} 不该置标记：{marker:?}");
    }
}

/// 采集被拒（at 畸形 → 400）时不置标记。
#[tokio::test]
async fn rejected_capture_leaves_no_marker() {
    let (status, marker) = capture_and_marker(COMPACT_CAPTURE.replace(
        "\"COMPACT\"",
        ",\"compact\":true,\"at\":\"not-a-timestamp\"",
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(marker.is_none(), "没落库就不置标记：{marker:?}");
}

/// 非 transcript 的 kind 带 `compact: true` → 204（照常落 events）、不置标记：
/// 唤醒只跟会话采集走。
#[tokio::test]
async fn capture_of_other_kinds_never_sets_the_wake_marker() {
    let body = COMPACT_CAPTURE
        .replace("\"kind\":\"transcript\"", "\"kind\":\"note\"")
        .replace("\"COMPACT\"", ",\"compact\":true");
    let (status, marker) = capture_and_marker(body).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        marker.is_none(),
        "非 transcript kind 不该置标记：{marker:?}"
    );
}
