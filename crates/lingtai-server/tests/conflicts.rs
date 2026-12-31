//! `GET /api/conflicts` + `POST /api/conflicts/{id}/resolve`（M86 A3，T4）
//! 行为测试——审阅队列 + 人工裁决终态：
//! 1. 队列：status 三态过滤（open 缺省 / resolved / dismissed / all）+
//!    limit 钳制（0 → 1）+ 确定性序（created_at DESC）；
//! 2. owner 门三态：超管全量 / 普通用户本人库（显式 owner=他人 403 指认）
//!    / 无鉴权信任态全量；超管 owner 入参可用；
//! 3. 参数守卫：status/owner 空串与未知 status 值 400；
//! 4. 裁决四分支状态机：confirm-keep-left（弃 right 归档）/ keep-right
//!    （弃 left 归档）/ 单侧 confirm（恢复 active，keep 拒收 400）/
//!    dismiss（在场记忆恢复 active，active 侧幂等跳过不落版本快照）；
//! 5. 版本链 reason：被弃侧归档快照 `conflict resolved by <actor>:
//!    keep <kept_id>`、恢复侧同款；dismiss 恢复 `conflict dismissed by
//!    <actor>: false positive`；
//! 6. 409 两形态：已裁决再裁 / 目标记忆态不符（外部归档）；
//! 7. 事件 `conflicts.resolved` payload 四键（conflict_id/action/keep/
//!    actor——keep 单侧/dismiss 显式 null；actor M80 口径 human:<user>，
//!    无鉴权回落 x-lingtai-actor 头）；
//! 8. body 校验：action/keep 值域 400、缺 action 422、双侧 confirm 缺
//!    keep 400、dismiss 带 keep 400；
//! 9. resolve 对象门：他人行 403 / 无行 404。

mod common;

use common::{DataDir, create_user_token};

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_store::backend::StoreBackend;
use lingtai_types::model::{
    ConflictKind, ConflictStatus, MemoryStatus, MemoryType, NewConflict, NewMemory,
};
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-m86-t4-bootstrap";

/// 无鉴权模式 router（transcripts_list.rs 同款：不挂身份中间件 =
/// ScopeGuard 信任态，与 authed 夹具共享同一 `Arc<Lingtai>`）。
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

/// 记忆播种（store 直写：status 参数化——Conflict 态走 set_status 落版本
/// 链，与 dream 置 Conflict 的真实路径同形）。
async fn seed_memory(
    lt: &Lingtai,
    body: &str,
    status: MemoryStatus,
) -> lingtai_types::model::Memory {
    let m = NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:bob".into(),
        title: Some("t".into()),
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let mem = lt.store.add_memory(&m).await.unwrap();
    if status != MemoryStatus::Active {
        lt.set_status(
            &mem.id,
            status,
            "dream",
            "audit_write: suspect contradiction",
            None,
        )
        .await
        .unwrap();
    }
    mem
}

/// 矛盾记录播种（store 直写；owner 参数化）。
async fn seed_conflict(
    lt: &Lingtai,
    owner: &str,
    left: &str,
    right: Option<String>,
    kind: ConflictKind,
) -> lingtai_types::model::ConflictRecord {
    lt.store
        .insert_conflict(&NewConflict {
            owner: owner.into(),
            kind,
            left_id: left.into(),
            right_id: right,
            evidence: Some("LLM 裁决理由摘要（已脱敏）".into()),
        })
        .await
        .unwrap()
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

/// POST JSON（可选 bearer 与额外头——无鉴权 actor 头回落的断言面）。
async fn post_json(
    app: &axum::Router,
    uri: &str,
    bearer: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    for (k, v) in extra_headers {
        b = b.header(*k, *v);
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
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
        })
    };
    (status, body)
}

/// 裸数组响应 → 行 id 序列。
fn ids(body: &serde_json::Value) -> Vec<&str> {
    body.as_array()
        .expect("响应应为裸数组")
        .iter()
        .map(|r| r["id"].as_str().expect("行应含 id"))
        .collect()
}

/// 播种一对「旧条 active + 新条 conflict」+ 双侧矛盾行（owner 参数化）。
async fn seed_pair(
    lt: &Lingtai,
    owner: &str,
) -> (lingtai_types::model::ConflictRecord, String, String) {
    let old = seed_memory(lt, "旧条：X 方案敲定", MemoryStatus::Active).await;
    let new = seed_memory(lt, "新条：Y 方案敲定", MemoryStatus::Conflict).await;
    let cf = seed_conflict(
        lt,
        owner,
        &old.id,
        Some(new.id.clone()),
        ConflictKind::OnWriteSuspect,
    )
    .await;
    (cf, old.id, new.id)
}

async fn resolve(
    app: &axum::Router,
    bearer: Option<&str>,
    id: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    post_json(
        app,
        &format!("/api/conflicts/{id}/resolve"),
        bearer,
        &[],
        body,
    )
    .await
}

async fn status_of(lt: &Lingtai, id: &str) -> MemoryStatus {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .expect("记忆应在场")
        .status
}

/// 组 1：队列 status 三态过滤 + 缺省 open + limit 钳制（0 → 1）+ 序。
#[tokio::test]
async fn queue_status_filter_and_limit_clamp() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;

    let (cf1, _old1, _new1) = seed_pair(&lt, "bob").await;
    // 隔 2ms 保证 created_at 严格递增（确定性序断言前提）
    std::thread::sleep(Duration::from_millis(2));
    let m3 = seed_memory(&lt, "孤证记忆", MemoryStatus::Conflict).await;
    let cf2 = seed_conflict(&lt, "bob", &m3.id, None, ConflictKind::AuditUnverifiable).await;

    // 缺省 = open：两行俱在、created_at DESC（新在前）
    let (status, body) = get(&app, "/api/conflicts", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf2.id.as_str(), cf1.id.as_str()], "{body}");
    assert_eq!(body[0]["status"], "open", "{body}");
    assert_eq!(body[0]["kind"], "audit_unverifiable", "{body}");
    assert_eq!(body[0]["evidence"], "LLM 裁决理由摘要（已脱敏）", "{body}");
    assert_eq!(body[0]["right_id"], serde_json::Value::Null, "{body}");

    // 单侧 confirm 裁决 cf2 → resolved
    let (status, body) = resolve(&app, Some(&bob_tok), &cf2.id, r#"{"action":"confirm"}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // resolved 过滤：恰 cf2；dismissed 过滤：空
    let (status, body) = get(&app, "/api/conflicts?status=resolved", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf2.id.as_str()], "{body}");
    let (status, body) = get(&app, "/api/conflicts?status=dismissed", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(ids(&body).is_empty(), "{body}");

    // open 过滤：恰 cf1；all：两行
    let (status, body) = get(&app, "/api/conflicts?status=open", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf1.id.as_str()], "{body}");
    let (status, body) = get(&app, "/api/conflicts?status=all", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf2.id.as_str(), cf1.id.as_str()], "{body}");

    // limit=0 钳 1（列表惯例 clamp(1,100)）：截最新一行
    let (status, body) = get(&app, "/api/conflicts?status=all&limit=0", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf2.id.as_str()], "{body}");

    // dismissed：cf1 驳回后可见
    let (status, body) = resolve(&app, Some(&bob_tok), &cf1.id, r#"{"action":"dismiss"}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = get(&app, "/api/conflicts?status=dismissed", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf1.id.as_str()], "{body}");
}

/// 组 2：owner 门三态——超管全量 / 普通用户本人库（显式他人 403）/
/// 无鉴权信任态全量；超管 owner 入参可用。
#[tokio::test]
async fn queue_owner_gate_three_states() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let _alice_tok = create_user_token(&app, BOOTSTRAP, "alice").await;

    let (cf_bob, _o, _n) = seed_pair(&lt, "bob").await;
    std::thread::sleep(Duration::from_millis(2));
    let (cf_alice, _o2, _n2) = seed_pair(&lt, "alice").await;
    std::thread::sleep(Duration::from_millis(2));
    let (cf_default, _o3, _n3) = seed_pair(&lt, "default").await;

    // 超管：全量三行（owner 入参缺省全量）
    let (status, body) = get(&app, "/api/conflicts", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body).len(), 3, "超管全量：{body}");

    // 超管 owner 入参可用（过滤 alice）
    let (status, body) = get(&app, "/api/conflicts?owner=alice", Some(BOOTSTRAP)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf_alice.id.as_str()], "{body}");

    // 普通用户：无入参 = 本人库（恰 bob 行）
    let (status, body) = get(&app, "/api/conflicts", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf_bob.id.as_str()], "{body}");
    assert_eq!(body[0]["owner"], "bob", "{body}");

    // 普通用户：显式 owner=本人 = 同上
    let (status, body) = get(&app, "/api/conflicts?owner=bob", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf_bob.id.as_str()], "{body}");

    // 普通用户：显式 owner=他人 → 403（治理裁决面指认越权，与 M53 列表
    // 的静默无视有意相左——显式索取他人队列是越权意图，不是拼错过滤）
    let (status, body) = get(&app, "/api/conflicts?owner=alice", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // 无鉴权信任态：全量（单 token 部署零漂移锚点）
    let noauth = noauth_router(&lt);
    let (status, body) = get(&noauth, "/api/conflicts", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body).len(), 3, "无鉴权全量：{body}");
    let _ = cf_default;
}

/// 组 3：参数守卫——status/owner 空串 400、未知 status 值 400。
#[tokio::test]
async fn queue_param_validation() {
    let data = DataDir::new();
    let (app, _lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    for uri in [
        "/api/conflicts?status=",
        "/api/conflicts?status=%20",
        "/api/conflicts?owner=",
        "/api/conflicts?status=garbage",
    ] {
        let (status, body) = get(&app, uri, Some(BOOTSTRAP)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} 应 400：{body}");
    }
}

/// 组 4a：confirm-keep-left——right（Conflict）归档 + 版本链 reason；left
/// 保持 active；行 resolved + resolution/审计三件；事件 payload 四键。
#[tokio::test]
async fn resolve_confirm_keep_left_archives_right() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let (cf, old_id, new_id) = seed_pair(&lt, "bob").await;

    let (status, body) = resolve(
        &app,
        Some(&bob_tok),
        &cf.id,
        r#"{"action":"confirm","keep":"left"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "resolved", "{body}");
    assert_eq!(body["resolution"], format!("keep {old_id}"), "{body}");
    assert_eq!(body["resolved_by"], "human:bob", "{body}");
    assert!(
        body["resolved_at"].as_str().is_some_and(|s| !s.is_empty()),
        "{body}"
    );

    // 状态机：left 保持 active；right Conflict → archived
    assert_eq!(status_of(&lt, &old_id).await, MemoryStatus::Active);
    assert_eq!(status_of(&lt, &new_id).await, MemoryStatus::Archived);

    // 版本链：被弃侧最后一条快照 reason/actor（可回滚锚点）
    let vs = lt.versions_of(&new_id).await.unwrap();
    let (vno, actor, reason, _at, _snap) = vs.last().expect("被弃侧应落归档快照");
    assert!(*vno >= 1);
    assert_eq!(actor, "human:bob");
    assert_eq!(
        reason.clone(),
        Some(format!("conflict resolved by human:bob: keep {old_id}")),
        "版本链 reason：{vs:?}"
    );
    // kept 侧（本就 active）幂等跳过：无新增版本快照
    let vs_old = lt.versions_of(&old_id).await.unwrap();
    assert!(vs_old.is_empty(), "active 侧跳过不落版本快照：{vs_old:?}");

    // 事件：conflicts.resolved payload 恰四键
    let evs = StoreBackend::list_events_by_kind(&*lt.store, "conflicts.resolved", 5)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "恰一条：{evs:?}");
    assert_eq!(evs[0].actor, "human:bob");
    assert_eq!(evs[0].payload["conflict_id"], cf.id, "{evs:?}");
    assert_eq!(evs[0].payload["action"], "confirm", "{evs:?}");
    assert_eq!(evs[0].payload["keep"], "left", "{evs:?}");
    assert_eq!(evs[0].payload["actor"], "human:bob", "{evs:?}");
    assert_eq!(
        evs[0].payload.as_object().map(|m| m.len()),
        Some(4),
        "payload 恰四键：{evs:?}"
    );
}

/// 组 4b：confirm-keep-right——left（active）归档 + right（Conflict）恢复
/// active；resolution=keep <right>。
#[tokio::test]
async fn resolve_confirm_keep_right_archives_left() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let (cf, old_id, new_id) = seed_pair(&lt, "bob").await;

    let (status, body) = resolve(
        &app,
        Some(&bob_tok),
        &cf.id,
        r#"{"action":"confirm","keep":"right"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "resolved", "{body}");
    assert_eq!(body["resolution"], format!("keep {new_id}"), "{body}");

    assert_eq!(status_of(&lt, &old_id).await, MemoryStatus::Archived);
    assert_eq!(status_of(&lt, &new_id).await, MemoryStatus::Active);

    // 双侧各自落一条裁决快照：left 归档快照 + right 恢复快照，reason 同款
    let vs_old = lt.versions_of(&old_id).await.unwrap();
    assert_eq!(
        vs_old.last().and_then(|(_, _, r, _, _)| r.clone()),
        Some(format!("conflict resolved by human:bob: keep {new_id}")),
        "{vs_old:?}"
    );
    let vs_new = lt.versions_of(&new_id).await.unwrap();
    assert_eq!(
        vs_new.last().and_then(|(_, _, r, _, _)| r.clone()),
        Some(format!("conflict resolved by human:bob: keep {new_id}")),
        "{vs_new:?}"
    );
}

/// 组 4c：单侧 confirm（right NULL）——裁决对象即 left：恢复 active、无
/// 弃置；keep 拒收 400（T4 设计裁定：静默忽略会掩盖调用方建模错误）；
/// 事件 keep 显式 null。
#[tokio::test]
async fn resolve_confirm_single_sided_restores_active() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let m = seed_memory(&lt, "证据链断裂的孤证", MemoryStatus::Conflict).await;
    let cf = seed_conflict(&lt, "bob", &m.id, None, ConflictKind::AuditUnverifiable).await;

    // keep 携带 → 400（单侧不收 keep）
    let (status, body) = resolve(
        &app,
        Some(&bob_tok),
        &cf.id,
        r#"{"action":"confirm","keep":"left"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // 裁决前状态未动（400 无副作用）
    assert_eq!(status_of(&lt, &m.id).await, MemoryStatus::Conflict);

    let (status, body) = resolve(&app, Some(&bob_tok), &cf.id, r#"{"action":"confirm"}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "resolved", "{body}");
    assert_eq!(body["resolution"], format!("keep {}", m.id), "{body}");
    assert_eq!(status_of(&lt, &m.id).await, MemoryStatus::Active);

    // 恢复快照 reason（统一式 kept=left）
    let vs = lt.versions_of(&m.id).await.unwrap();
    assert_eq!(
        vs.last().and_then(|(_, _, r, _, _)| r.clone()),
        Some(format!("conflict resolved by human:bob: keep {}", m.id)),
        "{vs:?}"
    );

    let evs = StoreBackend::list_events_by_kind(&*lt.store, "conflicts.resolved", 5)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload["keep"], serde_json::Value::Null, "{evs:?}");
    assert_eq!(evs[0].payload["action"], "confirm", "{evs:?}");
}

/// 组 4d：dismiss——误报：在场记忆恢复 active（active 侧幂等跳过不落
/// 快照）；行 dismissed；dismiss 带 keep → 400。
#[tokio::test]
async fn resolve_dismiss_restores_and_rejects_keep() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let (cf, old_id, new_id) = seed_pair(&lt, "bob").await;

    let (status, body) = resolve(
        &app,
        Some(&bob_tok),
        &cf.id,
        r#"{"action":"dismiss","keep":"left"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "dismiss 不收 keep：{body}");

    let (status, body) = resolve(&app, Some(&bob_tok), &cf.id, r#"{"action":"dismiss"}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "dismissed", "{body}");
    assert_eq!(body["resolution"], "dismiss false positive", "{body}");
    assert_eq!(body["resolved_by"], "human:bob", "{body}");

    // 双侧终局：old 本就 active（无新快照）；new Conflict → active
    assert_eq!(status_of(&lt, &old_id).await, MemoryStatus::Active);
    assert_eq!(status_of(&lt, &new_id).await, MemoryStatus::Active);
    assert!(
        lt.versions_of(&old_id).await.unwrap().is_empty(),
        "active 侧跳过"
    );
    let vs = lt.versions_of(&new_id).await.unwrap();
    assert_eq!(
        vs.last().and_then(|(_, _, r, _, _)| r.clone()),
        Some("conflict dismissed by human:bob: false positive".to_string()),
        "{vs:?}"
    );

    let evs = StoreBackend::list_events_by_kind(&*lt.store, "conflicts.resolved", 5)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload["action"], "dismiss", "{evs:?}");
    assert_eq!(evs[0].payload["keep"], serde_json::Value::Null, "{evs:?}");
}

/// 组 5：409 两形态——已裁决再裁（resolved/dismissed 均拒）+ 目标记忆态
/// 不符（外部归档：非 Conflict 且非 active）。
#[tokio::test]
async fn resolve_409_two_forms() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;

    // 形态一：已 resolved 再裁（confirm 后 dismiss / 再 confirm 均 409）
    let (cf, _o, _n) = seed_pair(&lt, "bob").await;
    let (status, _body) = resolve(
        &app,
        Some(&bob_tok),
        &cf.id,
        r#"{"action":"confirm","keep":"left"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for body in [
        r#"{"action":"dismiss"}"#,
        r#"{"action":"confirm","keep":"right"}"#,
    ] {
        let (status, body) = resolve(&app, Some(&bob_tok), &cf.id, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "已裁决再裁 409：{body}");
    }

    // 形态二：目标记忆态不符——被弃侧已被外部归档
    let (cf2, _o2, new2) = seed_pair(&lt, "bob").await;
    lt.set_status(
        &new2,
        MemoryStatus::Archived,
        "human:bob",
        "external archive",
        None,
    )
    .await
    .unwrap();
    let (status, body) = resolve(
        &app,
        Some(&bob_tok),
        &cf2.id,
        r#"{"action":"confirm","keep":"left"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "目标记忆态不符 409：{body}");

    // dismiss 面：在场记忆已归档同样 409
    let (cf3, old3, _n3) = seed_pair(&lt, "bob").await;
    lt.set_status(
        &old3,
        MemoryStatus::Archived,
        "human:bob",
        "external archive",
        None,
    )
    .await
    .unwrap();
    let (status, body) = resolve(&app, Some(&bob_tok), &cf3.id, r#"{"action":"dismiss"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

/// 组 6：resolve 对象门——他人行 403 / 无行 404 / 无鉴权信任态可裁（actor
/// 回落 x-lingtai-actor 头——M80 口径 fallback 惯例）。
#[tokio::test]
async fn resolve_gates_403_404_and_noauth_actor_fallback() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let _alice_tok = create_user_token(&app, BOOTSTRAP, "alice").await;
    let (cf_alice, _o, _n) = seed_pair(&lt, "alice").await;

    // bob 裁 alice 的行 → 403
    let (status, body) = resolve(
        &app,
        Some(&bob_tok),
        &cf_alice.id,
        r#"{"action":"confirm","keep":"left"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // 门拒绝无副作用：行仍 open
    let row = lt.store.get_conflict(&cf_alice.id).await.unwrap().unwrap();
    assert_eq!(row.status, ConflictStatus::Open);

    // 无行 → 404
    let (status, _body) = resolve(
        &app,
        Some(&bob_tok),
        "01nonexistent",
        r#"{"action":"dismiss"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 无鉴权信任态：可裁，actor 回落 x-lingtai-actor 头
    let noauth = noauth_router(&lt);
    let (cf_bob, _o2, _n2) = seed_pair(&lt, "bob").await;
    let (status, body) = post_json(
        &noauth,
        &format!("/api/conflicts/{}/resolve", cf_bob.id),
        None,
        &[("x-lingtai-actor", "human:ops")],
        r#"{"action":"confirm","keep":"left"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["resolved_by"], "human:ops", "{body}");
    let evs = StoreBackend::list_events_by_kind(&*lt.store, "conflicts.resolved", 5)
        .await
        .unwrap();
    assert_eq!(evs[0].actor, "human:ops", "{evs:?}");
    assert_eq!(evs[0].payload["actor"], "human:ops", "{evs:?}");
}

/// 组 7：body 校验——action/keep 值域 400、缺 action 422、双侧 confirm
/// 缺 keep 400（行不动）。
#[tokio::test]
async fn resolve_body_validation() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let (cf, _o, _n) = seed_pair(&lt, "bob").await;

    for (body, expect) in [
        (r#"{"action":"garbage"}"#, StatusCode::BAD_REQUEST),
        (
            r#"{"action":"confirm","keep":"middle"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"action":"dismiss","keep":"up"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (r#"{"action":"confirm"}"#, StatusCode::BAD_REQUEST), // 双侧缺 keep
        (r#"{"keep":"left"}"#, StatusCode::UNPROCESSABLE_ENTITY), // 缺 action
    ] {
        let (status, resp) = resolve(&app, Some(&bob_tok), &cf.id, body).await;
        assert_eq!(status, expect, "{body} → {expect}：{resp}");
    }
    // 校验失败零副作用：行仍 open
    let row = lt.store.get_conflict(&cf.id).await.unwrap().unwrap();
    assert_eq!(row.status, ConflictStatus::Open);
}

/// 审阅队列的侧记忆快照是维护性读：列一次队列不触两侧行的
/// `last_accessed_at`（快照照常在场）；随后的单条 GET 才触。
#[tokio::test]
async fn queue_snapshot_does_not_touch_side_recency() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let (cf, old_id, new_id) = seed_pair(&lt, "bob").await;

    let (status, body) = get(&app, "/api/conflicts", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf.id.as_str()], "{body}");
    assert_eq!(body[0]["left_memory"]["id"], old_id.as_str(), "左快照在场");
    assert_eq!(body[0]["right_memory"]["id"], new_id.as_str(), "右快照在场");
    for (ctx, id) in [("左侧", &old_id), ("右侧", &new_id)] {
        assert_eq!(
            lt.store
                .get_memory_quiet(id)
                .await
                .unwrap()
                .unwrap()
                .last_accessed_at,
            None,
            "列队列不触{ctx}行 last_accessed_at"
        );
    }

    // 对照锚：随后的单条 GET 才触
    let (status, _) = get(&app, &format!("/api/memories/{old_id}"), Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "bob 读本人行");
    assert!(
        lt.store
            .get_memory_quiet(&old_id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
            .is_some(),
        "单条 GET 触 recency（对照锚）"
    );
}
