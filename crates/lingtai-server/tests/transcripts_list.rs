//! `GET /api/transcripts`（M53 Task 2，spec §13）行为测试：底账列表/
//! 检索端点——七组断言：
//! 1. 超管/无鉴权全量列表 at DESC；owner/machine/session_id/project
//!    等值过滤（单独 + 组合）+ since/until 时间窗；
//! 2. q 子串命中/不命中/大小写不敏感；`%` 字面命中（escape_like 端到端）；
//! 3. 普通用户 owner 硬门（服务端强制 owner=本人，入参无视——M18
//!    「租户不可客户端声明」）；
//! 4. 七参（owner/machine/session_id/project/q/since/until）空串统一 400
//!    （守卫文案沿 /api/search）；非法 RFC3339 → 400；
//! 5. limit 钳制：limit=0 → max(1)；limit=500 → 100；offset 窗口；
//! 6. 裸数组响应 + 摘要投影（excerpt 前 200 字符 / content_len 字符数，
//!    content 不出库）；
//! 7. 既有 `GET /api/transcripts/{id}` 下钻零回归（列表 id → 200 exact）。

mod common;

use common::{DataDir, create_user_token};

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::session_summary::GenState;
use lingtai_server::{AppState, build_router};
use lingtai_types::model::{NewTranscript, TranscriptRecord};
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-m53-t2-bootstrap";

/// 无鉴权模式 router（与 authed_test_app 同一 `Arc<Lingtai>`——夹具共享，
/// 鉴权形态独立：不挂中间件 = ScopeGuard 信任态）。
fn noauth_router(lt: &Arc<Lingtai>) -> axum::Router {
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: GenState::default(),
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

/// at 可控的转录播种（M35 capture_transcript_timed——事件时间保真落库，
/// 时间窗/at DESC 断言的确定性来源）；返回落库行（id 供断言）。
async fn seed_at(
    lt: &Lingtai,
    owner: &str,
    machine: &str,
    project: &str,
    session: &str,
    content: &str,
    at: &str,
) -> TranscriptRecord {
    lt.capture_transcript_timed(
        &NewTranscript {
            owner: owner.into(),
            machine: machine.into(),
            project: project.into(),
            session_id: session.into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        },
        Some(at),
    )
    .await
    .unwrap()
    .record
}

/// 墙钟 at 的批量播种（limit 钳制的行数断言用——at 值不参与断言）。
async fn seed_bulk(lt: &Lingtai, session: &str) {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: "default".into(),
                machine: "m-bulk".into(),
                project: "p-bulk".into(),
                session_id: session.into(),
                agent: "claude-code".into(),
                content: "bulk row".into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap();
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
    let body = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
        })
    };
    (status, body)
}

/// 裸数组响应 → 行 id 序列（at DESC 断言的比对形）。
fn ids(body: &serde_json::Value) -> Vec<&str> {
    body.as_array()
        .expect("响应应为裸数组")
        .iter()
        .map(|r| r["id"].as_str().expect("行应含 id"))
        .collect()
}

/// 组 1a：超管全量列表 at DESC + 等值过滤栈（单独/组合）+ 时间窗。
#[tokio::test]
async fn superuser_full_list_at_desc_and_filter_stack() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let r1 = seed_at(
        &lt,
        "alice",
        "m1",
        "pA",
        "s1",
        "讨论 ABC 方案",
        "2026-03-01T10:00:00Z",
    )
    .await;
    let r2 = seed_at(
        &lt,
        "default",
        "m2",
        "pA",
        "s2",
        "进度记录",
        "2026-03-02T10:00:00Z",
    )
    .await;
    let r3 = seed_at(
        &lt,
        "default",
        "m1",
        "pB",
        "s3",
        "第三条",
        "2026-03-03T10:00:00Z",
    )
    .await;
    let r4 = seed_at(
        &lt,
        "bob",
        "m1",
        "pA",
        "s4",
        "bob 的私会话",
        "2026-03-04T10:00:00Z",
    )
    .await;

    // 全量：at DESC（超管无过滤——四主三租户全可见）
    let (status, body) = get(&app, "/api/transcripts", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![
            r4.id.as_str(),
            r3.id.as_str(),
            r2.id.as_str(),
            r1.id.as_str()
        ],
        "全量 at DESC：{body}"
    );

    // owner 等值
    let (status, body) = get(&app, "/api/transcripts?owner=alice", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![r1.id.as_str()], "owner=alice 过滤：{body}");

    // machine 等值（at DESC 序）
    let (_status, body) = get(&app, "/api/transcripts?machine=m1", Some(BOOTSTRAP)).await;
    assert_eq!(
        ids(&body),
        vec![r4.id.as_str(), r3.id.as_str(), r1.id.as_str()],
        "machine=m1：{body}"
    );

    // session_id 等值
    let (_status, body) = get(&app, "/api/transcripts?session_id=s2", Some(BOOTSTRAP)).await;
    assert_eq!(ids(&body), vec![r2.id.as_str()], "session_id=s2：{body}");

    // project 等值
    let (_status, body) = get(&app, "/api/transcripts?project=pB", Some(BOOTSTRAP)).await;
    assert_eq!(ids(&body), vec![r3.id.as_str()], "project=pB：{body}");

    // 组合（owner+machine，AND）
    let (_status, body) = get(
        &app,
        "/api/transcripts?owner=default&machine=m1",
        Some(BOOTSTRAP),
    )
    .await;
    assert_eq!(
        ids(&body),
        vec![r3.id.as_str()],
        "owner+machine 组合：{body}"
    );

    // 时间窗（闭区间，作用 at）：[03-02, 03-03] → r3/r2
    let (status, body) = get(
        &app,
        "/api/transcripts?since=2026-03-02T00:00:00Z&until=2026-03-03T23:59:59Z",
        Some(BOOTSTRAP),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![r3.id.as_str(), r2.id.as_str()],
        "since/until 闭区间：{body}"
    );

    // 无命中过滤 → 空数组（200 非错误）
    let (status, body) = get(&app, "/api/transcripts?owner=nobody", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), Vec::<&str>::new(), "无命中 → 空数组：{body}");
}

/// 组 1b：无鉴权模式（信任态）——全量 + owner 入参可用（与超管同分支）。
#[tokio::test]
async fn noauth_mode_full_list_and_owner_param_usable() {
    let data = DataDir::new();
    let lt = Arc::new(Lingtai::open(data.path()).unwrap());
    let r1 = seed_at(
        &lt,
        "alice",
        "m1",
        "pA",
        "s1",
        "alice 的会话",
        "2026-03-01T10:00:00Z",
    )
    .await;
    let r2 = seed_at(
        &lt,
        "default",
        "m2",
        "pA",
        "s2",
        "default 的会话",
        "2026-03-02T10:00:00Z",
    )
    .await;
    let app = noauth_router(&lt);

    // 无 token 直通全量
    let (status, body) = get(&app, "/api/transcripts", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![r2.id.as_str(), r1.id.as_str()],
        "无鉴权全量 at DESC：{body}"
    );

    // owner 入参可用
    let (status, body) = get(&app, "/api/transcripts?owner=alice", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![r1.id.as_str()],
        "无鉴权 owner 过滤：{body}"
    );
}

/// 组 2：q 子串命中/不命中/大小写不敏感；`%` 字面命中（escape_like 端到端
/// ——未转义时 `100%` 会同时误中 `100x`）。
#[tokio::test]
async fn q_substring_case_insensitive_and_percent_literal() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let r_pct = seed_at(
        &lt,
        "default",
        "m1",
        "p",
        "s-pct",
        "进度 100% 完成",
        "2026-03-01T10:00:00Z",
    )
    .await;
    // 100x 行不命中 q=100%（字面 % 不当通配符——命中集断言隐式覆盖）
    let _r_x = seed_at(
        &lt,
        "default",
        "m1",
        "p",
        "s-x",
        "纯度 100x 度量",
        "2026-03-02T10:00:00Z",
    )
    .await;
    let r_abc = seed_at(
        &lt,
        "default",
        "m1",
        "p",
        "s-abc",
        "讨论 abc 方案",
        "2026-03-03T10:00:00Z",
    )
    .await;

    // q 大小写不敏感命中（q=ABC ↔ content abc）
    let (status, body) = get(&app, "/api/transcripts?q=ABC", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![r_abc.id.as_str()],
        "q=ABC 命中 abc（大小写不敏感）：{body}"
    );

    // q 含 % 字面（URL 编码 %25）：只中含字面 % 的行，不误中 100x
    let (status, body) = get(&app, "/api/transcripts?q=100%25", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![r_pct.id.as_str()],
        "q=100% 字面命中（escape_like 端到端）：{body}"
    );

    // 不命中 → 空数组
    let (status, body) = get(&app, "/api/transcripts?q=zzz不存在的串", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), Vec::<&str>::new(), "q 不命中 → 空数组：{body}");
}

/// 组 3：普通用户 owner 硬门——服务端强制 owner=本人，入参无视（不报错，
/// 200 只含本人行；M18「租户不可客户端声明」）。
#[tokio::test]
async fn normal_user_owner_hard_gate_ignores_param() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let rb = seed_at(
        &lt,
        "bob",
        "m1",
        "p",
        "s-bob",
        "bob 自己的会话",
        "2026-03-01T10:00:00Z",
    )
    .await;
    let _ra = seed_at(
        &lt,
        "alice",
        "m1",
        "p",
        "s-alice",
        "alice 的会话",
        "2026-03-02T10:00:00Z",
    )
    .await;
    let _rd = seed_at(
        &lt,
        "default",
        "m1",
        "p",
        "s-default",
        "超管的会话",
        "2026-03-03T10:00:00Z",
    )
    .await;

    // ?owner=alice 入参被无视：200（非 403/400），只含 bob 的行
    let (status, body) = get(&app, "/api/transcripts?owner=alice", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![rb.id.as_str()],
        "owner 入参被硬门无视，只含 bob 行：{body}"
    );
    assert_eq!(body[0]["owner"], "bob", "行 owner 应为 bob：{body}");

    // 无入参：同样只含 bob 行（硬门不依赖入参）
    let (status, body) = get(&app, "/api/transcripts", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![rb.id.as_str()],
        "无入参硬门仍只含 bob 行：{body}"
    );

    // bob 行夹具的时间窗 + q 过滤在硬门之上仍可用（AND 叠加）
    let (status, body) = get(
        &app,
        "/api/transcripts?since=2026-03-02T00:00:00Z",
        Some(&bob_tok),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        Vec::<&str>::new(),
        "硬门与时间窗 AND：bob 行在窗外：{body}"
    );
}

/// 组 4：七参空串统一 400（守卫文案沿 /api/search）；纯空白同拒；
/// 非法 RFC3339（无时区/垃圾串）→ 400。
#[tokio::test]
async fn empty_string_params_and_bad_rfc3339_rejected() {
    let data = DataDir::new();
    let (app, _lt) = common::authed_test_app(data.path(), BOOTSTRAP);

    for name in [
        "owner",
        "machine",
        "session_id",
        "project",
        "q",
        "since",
        "until",
    ] {
        let (status, body) = get(&app, &format!("/api/transcripts?{name}="), Some(BOOTSTRAP)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}= 空：{body}");
        assert_eq!(
            body["error"],
            format!("parameter `{name}` must not be empty; omit it to disable the filter"),
            "{name}= 空串守卫文案：{body}"
        );
    }

    // 纯空白串同拒（trim 口径）
    let (status, body) = get(&app, "/api/transcripts?q=%20", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "q=纯空白：{body}");

    // 非法 RFC3339：垃圾串 / 缺时区 → 400
    let (status, body) = get(&app, "/api/transcripts?since=not-a-date", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "since 非法：{body}");
    let (status, body) = get(
        &app,
        "/api/transcripts?until=2026-03-01T00:00:00",
        Some(BOOTSTRAP),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "until 缺时区：{body}");
}

/// 组 5a：limit 钳制——limit=0 → max(1)（非空单行）；offset 窗口。
#[tokio::test]
async fn limit_zero_floors_to_one_and_offset_windows() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let r1 = seed_at(
        &lt,
        "default",
        "m",
        "p",
        "s1",
        "第一条",
        "2026-03-01T10:00:00Z",
    )
    .await;
    let r2 = seed_at(
        &lt,
        "default",
        "m",
        "p",
        "s2",
        "第二条",
        "2026-03-02T10:00:00Z",
    )
    .await;
    let r3 = seed_at(
        &lt,
        "default",
        "m",
        "p",
        "s3",
        "第三条",
        "2026-03-03T10:00:00Z",
    )
    .await;

    // limit=0 → 钳 1：返回首行（at DESC 首行 = 最新），非空非全量
    let (status, body) = get(&app, "/api/transcripts?limit=0", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![r3.id.as_str()],
        "limit=0 → max(1) 单行：{body}"
    );

    // offset 窗口：limit=1&offset=1 → 次新行
    let (status, body) = get(&app, "/api/transcripts?limit=1&offset=1", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![r2.id.as_str()],
        "limit/offset 窗口：{body}"
    );

    // 缺省 limit=20：三行全量
    let (_status, body) = get(&app, "/api/transcripts", Some(BOOTSTRAP)).await;
    assert_eq!(ids(&body).len(), 3, "缺省 limit=20 全量：{body}");
    let _ = (r1, r2, r3);
}

/// 组 5b：limit=500 → 钳 100（101 行夹具下恰回 100）。
#[tokio::test]
async fn limit_500_caps_at_100() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    for i in 0..101 {
        seed_bulk(&lt, &format!("s-bulk-{i}")).await;
    }
    let (status, body) = get(&app, "/api/transcripts?limit=500", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body.as_array().unwrap().len(),
        100,
        "limit=500 → 钳 100：{body}"
    );
}

/// 组 6：裸数组形态 + 摘要投影——excerpt 前 200 字符（中文按字符）、
/// content_len 字符数、content 全文不出现在列表响应。
#[tokio::test]
async fn bare_array_summary_projection_without_content() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    // 300 汉字 + 2 字符尾巴 → content_len = 302，excerpt = 前 200 汉字
    let content = format!("{}尾巴", "汉".repeat(300));
    let row = seed_at(
        &lt,
        "default",
        "m1",
        "p1",
        "s1",
        &content,
        "2026-03-01T10:00:00Z",
    )
    .await;

    let (status, body) = get(&app, "/api/transcripts", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.is_array(), "响应应为裸数组而非对象包裹：{body}");
    assert_eq!(body.as_array().unwrap().len(), 1, "单行夹具：{body}");
    let r = &body[0];
    assert_eq!(r["id"], row.id.as_str(), "id 在场：{body}");
    assert_eq!(r["owner"], "default", "owner 在场：{body}");
    assert_eq!(r["machine"], "m1", "machine 在场：{body}");
    assert_eq!(r["project"], "p1", "project 在场：{body}");
    assert_eq!(r["session_id"], "s1", "session_id 在场：{body}");
    assert_eq!(r["agent"], "claude-code", "agent 在场：{body}");
    assert_eq!(
        r["at"], "2026-03-01T10:00:00.000000000Z",
        "at 库内归一定宽形态：{body}"
    );
    assert_eq!(
        r["excerpt"],
        "汉".repeat(200),
        "excerpt = 前 200 字符：{body}"
    );
    assert_eq!(
        r["excerpt"].as_str().unwrap().chars().count(),
        200,
        "中文按字符非字节：{body}"
    );
    assert_eq!(r["content_len"], 302, "content_len = 字符数：{body}");
    assert!(
        r.get("content").is_none(),
        "content 全文不出列表（摘要投影）：{body}"
    );
}

/// 组 7：既有 `GET /api/transcripts/{id}` 下钻零回归——列表行 id 直取
/// 200 exact 全文（与列表摘要投影互补：全文经下钻）。
#[tokio::test]
async fn row_id_drilldown_zero_regression() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let content = "敲定用 pnpm；回滚脚本在 scripts/rollback.sh。";
    let row = seed_at(
        &lt,
        "default",
        "mac-1",
        "p1",
        "s1",
        content,
        "2026-03-01T10:00:00Z",
    )
    .await;

    // 列表 → 拿行 id
    let (status, body) = get(&app, "/api/transcripts", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![row.id.as_str()],
        "列表含新端点夹具行：{body}"
    );

    // 列表 id → 直取既有 {id} 端点：200 exact + 全文（零回归）
    let (status, body) = get(
        &app,
        &format!("/api/transcripts/{}", row.id),
        Some(BOOTSTRAP),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "exact", "下钻 exact：{body}");
    assert_eq!(body["content"], content, "下钻全文：{body}");
    assert_eq!(body["owner"], "default", "下钻 owner：{body}");
}

/// M113/R7-I② transcripts 列表 X-Total-Count：同过滤栈 COUNT——
/// limit 小于 total 时头值不变（窗口元数据与页内行数解耦）；
/// 普通用户 owner 硬门同步生效于计数（只数本人行）。
#[tokio::test]
async fn total_count_header_window_decoupled() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    seed_at(
        &lt,
        "default",
        "m1",
        "pA",
        "s1",
        "甲正文",
        "2026-03-01T10:00:00Z",
    )
    .await;
    seed_at(
        &lt,
        "default",
        "m2",
        "pA",
        "s2",
        "乙正文",
        "2026-03-02T10:00:00Z",
    )
    .await;
    seed_at(
        &lt,
        "alice",
        "m3",
        "pA",
        "s3",
        "丙正文（他人行）",
        "2026-03-03T10:00:00Z",
    )
    .await;

    let total_of = |uri: &'static str| {
        let app = app.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header("authorization", format!("Bearer {BOOTSTRAP}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            resp.headers()
                .get("x-total-count")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .expect("X-Total-Count 在场")
        }
    };
    // 超管全量 = 3；limit=1 窗口头值仍 3（解耦）
    assert_eq!(total_of("/api/transcripts").await, 3);
    assert_eq!(total_of("/api/transcripts?limit=1").await, 3);
    // 过滤栈同步进计数
    assert_eq!(total_of("/api/transcripts?project=pA").await, 3);
    assert_eq!(total_of("/api/transcripts?owner=alice").await, 1);
}
