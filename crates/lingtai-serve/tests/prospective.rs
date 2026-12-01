//! M96（spec §三/§五/§六/§七，T4）REST 面端到端：add 可选 `trigger_at`
//! （归一 201 落库 / 非法 400 / 缺省零漂移 / 过去时间合法=审批后立即触发）
//! 与 PATCH 编辑面（传值即归一设值 + fired_at 强制重置 None；不传两键
//! 保旧）、ack 路由（owner 门 403 / 双字段归零 / 幂等 200 acked=0 /
//! 未知 404）、events 路由白名单投影（memory.due/memory.ack 进、payload
//! 只放 memory_id/trigger_at——body/scope 永不出）、stats 顶层
//! `prospective` 两键段（dream 五键冻结不动）。
//!
//! 顺带锁 R-M96-T2c（T2 审查 Minor-2）：upsert-by-source 两键
//! 「传入即设/不传保旧/空串视同缺席」三态语义 + 非法形态 400（归一收口
//! R-M96-T1a 的 watch 请求键面）。

mod common;

use common::{DataDir, authed_test_app, create_user_via_api};
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::Lingtai;
use lingtai_core::backend::{MEMORY_ACK_EVENT_KIND, MEMORY_DUE_EVENT_KIND};
use lingtai_core::model::{MemoryStatus, MemoryType, NewMemory};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::{AppState, build_router};
use tower::ServiceExt;

/// 无鉴权态 AppState（memory_ttl.rs 同款——add/PATCH/stats/upsert 的
/// 行为面不依赖身份；owner 门单独走 authed 用例）。
fn state_with(dir: &Path) -> (Arc<Lingtai>, axum::Router) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    let st = AppState {
        lt: lt.clone(),
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
    };
    (lt, build_router(st))
}

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<String>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::String(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    };
    (status, v)
}

/// 服务端当前时刻（RFC3339 Z 纳秒定长——与 due_sched tick / stats handler
/// 同形态；fire/断言共用同一时钟基准）。
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// 直落一条挂账 active 行（绕过 HTTP 造数——owner 门/events/stats 用例
/// 的种子形态）。
async fn seed_trigger_row(
    lt: &Lingtai,
    scope: &str,
    body: &str,
    trigger_at: &str,
) -> lingtai_core::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: Some("到期触发种子行".into()),
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: Some(trigger_at.into()),
        fired_at: None,
    })
    .await
    .unwrap()
}

/// ①②③：add 可选 trigger_at——过去时间合法（201 + 归一落库 + 审批后
/// 立即进 due 扫描面）、非法形态 400（文案含键名与 RFC3339 指引）、
/// 缺省两字段 None（行与响应 wire 双零漂移）。
#[tokio::test]
async fn rest_add_trigger_at_key_normalized_invalid_400_absent_zero_drift() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    // ① 过去时间合法 = 立即触发特性（不校验必须未来）：201 + 落库为归一
    //    UTC Z 纳秒定长串（R-M96-T1a——sqlite TEXT 字典序 due 比较前提）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"semantic","body":"十二月五号和小王复盘项目","trigger_at":"2020-01-01T00:00:00Z"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let past_id = v["id"].as_str().unwrap().to_string();
    let m = lt.get(&past_id).await.unwrap().unwrap();
    assert_eq!(
        m.trigger_at.as_deref(),
        Some("2020-01-01T00:00:00.000000000Z"),
        "落库为归一定长串（+08:00 等入参形态统一）：{:?}",
        m.trigger_at
    );
    assert!(
        m.fired_at.is_none(),
        "写入面 fired_at 恒 None（wire 不暴露）"
    );
    // 带时区偏移入参 → 同一 UTC 时刻归一（双后端入参形态统一）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"semantic","body":"另一条带偏移时区的到期约定","trigger_at":"2030-06-01T08:00:00+08:00"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let m = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        m.trigger_at.as_deref(),
        Some("2030-06-01T00:00:00.000000000Z"),
        "偏移时区归一到 UTC Z：{:?}",
        m.trigger_at
    );

    // ① 续：REST 写入落 pending（M1 审核队列）→ pending 不进扫描面；
    //    审批翻 active 后过去时刻行立即 due（「写入即生效」闭环）
    let due = lt
        .store
        .list_due_triggers(&now_rfc3339(), 100)
        .await
        .unwrap();
    assert!(
        due.iter().all(|m| m.id != past_id),
        "pending 行不进 due 扫描面（治理门）"
    );
    let (s, _) = req(
        &app,
        "POST",
        &format!("/api/memories/{past_id}/status"),
        Some(r#"{"status":"active"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let due = lt
        .store
        .list_due_triggers(&now_rfc3339(), 100)
        .await
        .unwrap();
    assert!(
        due.iter().any(|m| m.id == past_id),
        "审批后过去时刻行立即 due（过去时间合法=立即触发）"
    );

    // ② 非法形态 → 400（文案含键名 trigger_at 与 RFC3339 格式指引）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"semantic","body":"格式错的到期约定","trigger_at":"not-a-date"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "非法 trigger_at 400：{v}");
    let msg = v["error"].as_str().unwrap();
    assert!(
        msg.contains("trigger_at") && msg.contains("RFC3339"),
        "文案含键名与格式指引：{msg}"
    );
    // 缺时区形态同拒（RFC3339 带时区强制——normalize_bound 同口径）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(
            r#"{"type":"semantic","body":"缺时区的到期约定","trigger_at":"2030-06-01T00:00:00"}"#
                .into(),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "缺时区 400：{v}");

    // ③ 缺省零漂移：行两字段 None + 响应 wire 无 trigger_at 键
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories",
        Some(r#"{"type":"semantic","body":"不带触发键的普通记忆正文"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let plain_id = v["id"].as_str().unwrap().to_string();
    assert!(
        v.get("trigger_at").is_none(),
        "响应 wire 不带 trigger_at 键（DTO 零漂移）：{v}"
    );
    let m = lt.get(&plain_id).await.unwrap().unwrap();
    assert!(
        m.trigger_at.is_none() && m.fired_at.is_none(),
        "行两字段 None"
    );
}

/// ④：ack 路由——owner 门（非 owner 403 / 超管通）+ 归零语义（get 后
/// trigger_at/fired_at 双 None）+ memory.ack 事件 + 未知 id 404 + 幂等
/// 重复 ack 200 {acked:0}。
#[tokio::test]
async fn rest_ack_owner_gate_reset_idempotent_and_404() {
    const BOOTSTRAP: &str = "tok-m96-t4-bootstrap";
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let alice = create_user_via_api(&app, BOOTSTRAP, "alice", false).await;
    let bob = create_user_via_api(&app, BOOTSTRAP, "bob", false).await;

    // 种子：alice 库一条已 fire 的挂账行（due→ack 观测闭环的成对面）
    let m = seed_trigger_row(
        &lt,
        "personal:alice",
        "和小王复盘的到期事项正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    lt.store
        .fire_due_triggers(std::slice::from_ref(&m.id), &now_rfc3339())
        .await
        .unwrap();
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert!(row.fired_at.is_some(), "前置：已 fire");

    // 非 owner（bob 对 personal:alice 无行）→ 403（沿 set_status 的门形态）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/memories/{}/ack", m.id))
                .header("authorization", format!("Bearer {bob}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "非 owner 403");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert!(
        row.trigger_at.is_some() && row.fired_at.is_some(),
        "403 不得动行（fail-closed）"
    );

    // 未知 id → 404（ack_trigger 对未知 id 静默 0，404 由路由预取收口）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/memories/01AAAAAAAAAAAAAAAAAAAAAAAA/ack")
                .header("authorization", format!("Bearer {alice}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "未知 id 404");

    // owner（alice）→ 200 {acked:1} + 两字段归零 + memory.ack 事件
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/memories/{}/ack", m.id))
                .header("authorization", format!("Bearer {alice}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["acked"], 1, "owner ack 归一：{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert!(
        row.trigger_at.is_none() && row.fired_at.is_none(),
        "ack 后两字段归零（行保留普通记忆化）：{:?}/{:?}",
        row.trigger_at,
        row.fired_at
    );
    assert_eq!(row.body, "和小王复盘的到期事项正文", "行本体保留");
    let acks = lt
        .store
        .list_events_by_kind(MEMORY_ACK_EVENT_KIND, 10)
        .await
        .unwrap();
    assert_eq!(acks.len(), 1, "memory.ack 事件恰一条");
    assert_eq!(acks[0].payload["memory_id"], serde_json::json!(m.id));
    // R-M96-T4b：REST ack 事件 actor = 调用者身份（set_status 同源——
    // guard.actor() 有身份 human:<user>；「谁 ack 的」审计可辨）
    assert_eq!(
        acks[0].actor, "human:alice",
        "REST ack 事件 actor=调用者（human:<user> 形态）"
    );

    // 幂等：重复 ack → 200 {acked:0}（不报错、不再落事件）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/memories/{}/ack", m.id))
                .header("authorization", format!("Bearer {alice}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "重复 ack 幂等 200");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["acked"], 0, "重复 ack acked=0：{v}");
    let acks = lt
        .store
        .list_events_by_kind(MEMORY_ACK_EVENT_KIND, 10)
        .await
        .unwrap();
    assert_eq!(acks.len(), 1, "no-op 不再落 memory.ack 事件");

    // 超管（bootstrap）旁路通：他人库行 ack 可达（status 面同门形态）
    let m2 = seed_trigger_row(
        &lt,
        "personal:alice",
        "超管代收的第二条到期事项",
        "2020-01-01T00:00:00Z",
    )
    .await;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/memories/{}/ack", m2.id))
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "超管旁路通");
}

/// ⑤：GET /api/stats——dream 五键原样（accept-m7 冻结）+ 顶层 prospective
/// {pending, fired_24h} 两键段计数正确；ack 后两键均回落。
#[tokio::test]
async fn rest_stats_prospective_segment_and_dream_five_keys() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    // 种子：两条挂账（一 pending 一 active——stats 的 pending 无状态门，
    // 两行都计 pending）+ 一条 fire（计 fired_24h）
    let _p = seed_trigger_row(
        &lt,
        "personal:hjx",
        "待审状态的挂账到期行",
        "2030-01-01T00:00:00Z",
    )
    .await;
    let _a = seed_trigger_row(
        &lt,
        "personal:hjx",
        "已挂账的活跃到期行正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    let f = seed_trigger_row(
        &lt,
        "personal:hjx",
        "已触发待消费的到期行",
        "2020-01-01T00:00:00Z",
    )
    .await;
    lt.store
        .fire_due_triggers(std::slice::from_ref(&f.id), &now_rfc3339())
        .await
        .unwrap();
    // 普通行不计任何键（零漂移对照）
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: None,
        body: "不带触发的普通记忆对照行".into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
    })
    .await
    .unwrap();

    let (s, v) = req(&app, "GET", "/api/stats", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // dream 五键冻结（accept-m7）：恰五键、键集不变
    let dream = v["dream"].as_object().unwrap();
    assert_eq!(dream.len(), 5, "dream 段恒五键：{dream:?}");
    assert!(
        dream
            .keys()
            .all(|k| ["encode", "audit", "upgrade", "merge", "decay"].contains(&k.as_str())),
        "键集冻结：{dream:?}"
    );
    // prospective 两键段：pending=2（挂账未触发，无状态门）+ fired_24h=1
    let pros = v["prospective"].as_object().expect("prospective 段在场");
    assert_eq!(pros.len(), 2, "prospective 恰两键：{pros:?}");
    assert_eq!(
        v["prospective"]["pending"], 2,
        "挂账未触发两行（pending 态也计）：{v}"
    );
    assert_eq!(
        v["prospective"]["fired_24h"], 1,
        "24h 窗口内已触发未 ack：{v}"
    );

    // ack 后：该行两键均回落（pending/fired_24h 都不再计）
    lt.store.ack_trigger(&f.id, "t2-stats-acker").await.unwrap();
    let (s, v) = req(&app, "GET", "/api/stats", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["prospective"]["pending"], 2, "ack 不动挂账行计数");
    assert_eq!(
        v["prospective"]["fired_24h"], 0,
        "ack 后 fired_24h 回落：{v}"
    );
}

/// ⑥：GET /api/events——memory.due/memory.ack 入 kind 白名单可见，payload
/// 投影只含 memory_id/trigger_at（body/scope/target_id 等白名单外键不出
/// 路由——M95 跨租户泄露面收敛口径）。
#[tokio::test]
async fn rest_events_whitelists_due_ack_and_projects_payload() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    // 种子 + fire：memory.due 事件 payload {memory_id, body, trigger_at, scope}
    let m = seed_trigger_row(
        &lt,
        "personal:hjx",
        "事件投影断言用的到期正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    lt.store
        .fire_due_triggers(std::slice::from_ref(&m.id), &now_rfc3339())
        .await
        .unwrap();
    let (s, v) = req(&app, "GET", "/api/events?limit=100", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let due_ev = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == MEMORY_DUE_EVENT_KIND)
        .expect("memory.due 在 kind 白名单内可见")
        .clone();
    assert_eq!(
        due_ev["actor"], "prospective",
        "fire 事件 actor=prospective"
    );
    // payload 投影：恰 memory_id/trigger_at 两键
    let payload = due_ev["payload"].as_object().unwrap();
    assert_eq!(payload.len(), 2, "due payload 投影恰两键：{payload:?}");
    assert_eq!(payload["memory_id"], serde_json::json!(m.id));
    assert_eq!(
        payload["trigger_at"],
        serde_json::json!("2020-01-01T00:00:00.000000000Z"),
        "trigger_at 呈现键在场（归一形态）"
    );
    let body_str = serde_json::to_string(&v).unwrap();
    assert!(
        !body_str.contains("事件投影断言用的到期正文"),
        "body 永不出 events 路由：{body_str}"
    );
    assert!(
        !body_str.contains("personal:hjx"),
        "scope 白名单外键不出 events 路由：{body_str}"
    );

    // ack 后：memory.ack 事件入白名单可见，payload 恰 memory_id 一键
    lt.store
        .ack_trigger(&m.id, "t2-events-acker")
        .await
        .unwrap();
    let (s, v) = req(&app, "GET", "/api/events?limit=100", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ack_ev = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == MEMORY_ACK_EVENT_KIND)
        .expect("memory.ack 在 kind 白名单内可见")
        .clone();
    let payload = ack_ev["payload"].as_object().unwrap();
    assert_eq!(payload.len(), 1, "ack payload 投影恰一键：{payload:?}");
    assert_eq!(payload["memory_id"], serde_json::json!(m.id));
}

/// R-M96-T2c（T2 审查 Minor-2）：upsert-by-source 两键三态语义 serve 级
/// 锁定——传入即设（归一）/ 不传保旧（watch 零漂移）/ 空串视同缺席
/// （防裸 "" 落库后字典序恒 due 的伪触发）；非法非空串 400。create 分支
/// 同语义（空串缺席 / 传值归一 / 非法 400）。
#[tokio::test]
async fn upsert_prospective_two_keys_three_state_semantics() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    // 种子：服务端已有一条挂账已 fire 的镜像行（模拟他机已推送）
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("服务端标题".into()),
            body: "第一版到期镜像正文".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec!["auto-memory".into()],
            sources: vec!["lt:file:memories/prospective.md".into()],
            expires_at: None,
            trigger_at: Some("2030-01-01T00:00:00Z".into()),
            fired_at: Some("2026-11-01T00:00:00Z".into()),
        })
        .await
        .unwrap();
    let fresh = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        + 100.0;

    // 不传两键（watch push 形态）→ 双保旧（不得静默清空已挂账/已触发状态）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:memories/prospective.md","body":"第二版正文（不携两键）","mtime":{fresh}}}"#
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(
        row.trigger_at.as_deref(),
        Some("2030-01-01T00:00:00.000000000Z")
    );
    assert_eq!(
        row.fired_at.as_deref(),
        Some("2026-11-01T00:00:00Z"),
        "不传保旧"
    );

    // 传入即设（归一形态落库）——fired_at 不联动重置（导入还原面语义：
    // 本家导出成对携带，重置会破坏 fired 状态还原）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:memories/prospective.md","body":"第三版正文（改挂新时刻）",
                "trigger_at":"2031-06-01T08:00:00+08:00","fired_at":"","mtime":{fresh}}}"#
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(
        row.trigger_at.as_deref(),
        Some("2031-06-01T00:00:00.000000000Z"),
        "传入即设（归一 UTC Z）：{:?}",
        row.trigger_at
    );
    assert_eq!(
        row.fired_at.as_deref(),
        Some("2026-11-01T00:00:00Z"),
        "fired_at 空串视同缺席 → 保旧（不联动重置）"
    );

    // 空串 trigger_at 视同缺席 → 保旧（防裸 "" 字典序恒 due 的伪触发）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:memories/prospective.md","body":"第四版正文（空串触发键）",
                "trigger_at":"","mtime":{fresh}}}"#
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(
        row.trigger_at.as_deref(),
        Some("2031-06-01T00:00:00.000000000Z"),
        "空串视同缺席 → 保旧"
    );

    // 非法非空串 → 400（R-M96-T1a 归一收口的 watch 请求键面）
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:memories/prospective.md","body":"第五版正文（非法触发键）",
                "trigger_at":"not-a-date","mtime":{fresh}}}"#
        )),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "upsert 非法 trigger_at 400：{v}"
    );

    // create 分支：空串缺席 → 行 None；传值 → 归一落库；非法 → 400
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:memories/create-blank.md","body":"新建行（空串两键）",
                "trigger_at":"","fired_at":"","mtime":{fresh}}}"#
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], true, "新 source 建行：{v}");
    let blank_id = v["id"].as_str().unwrap().to_string();
    let row = lt.get(&blank_id).await.unwrap().unwrap();
    assert!(
        row.trigger_at.is_none() && row.fired_at.is_none(),
        "create 空串两键视同缺席"
    );
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:memories/create-set.md","body":"新建行（带触发键）",
                "trigger_at":"2032-01-01T00:00:00Z","mtime":{fresh}}}"#
        )),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        row.trigger_at.as_deref(),
        Some("2032-01-01T00:00:00.000000000Z"),
        "create 传值归一落库"
    );
    let (s, v) = req(
        &app,
        "POST",
        "/api/memories/upsert-by-source",
        Some(format!(
            r#"{{"source":"lt:file:memories/create-bad.md","body":"新建行（非法触发键）",
                "trigger_at":"bad","mtime":{fresh}}}"#
        )),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "create 非法 trigger_at 400：{v}"
    );
}

/// ⑥（carry #3，spec §三）：PATCH 编辑面——改 trigger_at（传值）时
/// fired_at 强制重置 None（新触发周期）；不改时两键保旧；非法形态 400。
#[tokio::test]
async fn patch_trigger_at_resets_fired_at_and_preserves_when_absent() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    // 种子：挂账 + fire（fired_at 在场——重置语义的观察前提）
    let m = seed_trigger_row(
        &lt,
        "personal:hjx",
        "PATCH 重置语义断言用的到期正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    lt.store
        .fire_due_triggers(std::slice::from_ref(&m.id), &now_rfc3339())
        .await
        .unwrap();

    // 不改 trigger_at（只改 title）→ 两键保旧（fired 状态跨无关编辑存活）
    let (s, v) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{}", m.id),
        Some(r#"{"title":"改标题不动触发"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(
        row.trigger_at.as_deref(),
        Some("2020-01-01T00:00:00.000000000Z")
    );
    assert!(row.fired_at.is_some(), "不改 trigger_at 时 fired_at 保旧");

    // 改 trigger_at（传值）→ 归一设值 + fired_at 强制重置 None（新触发周期）
    let (s, v) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{}", m.id),
        Some(r#"{"trigger_at":"2033-06-01T08:00:00+08:00"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert_eq!(
        row.trigger_at.as_deref(),
        Some("2033-06-01T00:00:00.000000000Z"),
        "PATCH 传值归一设值：{:?}",
        row.trigger_at
    );
    assert!(
        row.fired_at.is_none(),
        "改 trigger_at 强制重置 fired_at（新触发周期）"
    );

    // 非法形态 → 400（与 save 面同口径）
    let (s, v) = req(
        &app,
        "PATCH",
        &format!("/api/memories/{}", m.id),
        Some(r#"{"trigger_at":"bad"}"#.into()),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "PATCH 非法 trigger_at 400：{v}");
}

/// ⑦（R-M96-T4a 消费面兑现，T5）：UI 详情 fields 表 prospective 两行
/// ——挂账已 fire 行如实渲染归一 trigger_at（「何时到期」）+ 落账
/// fired_at；ack 归零后 / 普通记忆两行渲 `—`（M93 T4 expires_at 展示
/// 先例同款；渲染源是 core Memory 非 MemoryDto——两行即读键呈现的 UI
/// 消费面兑现）。
#[tokio::test]
async fn ui_detail_shows_prospective_fields() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());

    // 种子：挂账 + fire（fired_at 落账——读键呈现的观察前提）
    let m = seed_trigger_row(
        &lt,
        "personal:hjx",
        "UI 详情呈现断言用的到期正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    lt.store
        .fire_due_triggers(std::slice::from_ref(&m.id), &now_rfc3339())
        .await
        .unwrap();

    // 挂账已 fire：两行如实渲染（归一 trigger_at + 落账 fired_at）
    let (s, page) = req(&app, "GET", &format!("/memories/{}", m.id), None).await;
    assert_eq!(s, StatusCode::OK);
    let page = page.as_str().unwrap();
    assert!(
        page.contains("<tr><th>trigger_at</th><td>2020-01-01T00:00:00.000000000Z</td></tr>"),
        "详情表 trigger_at 行带归一值：{page}"
    );
    assert!(
        page.contains("<tr><th>fired_at</th><td>2"),
        "详情表 fired_at 行带落账值：{page}"
    );

    // ack 归零后：两行渲 `—`（行普通记忆化——不再提醒）
    lt.store.ack_trigger(&m.id, "t2-ui-acker").await.unwrap();
    let (s, page) = req(&app, "GET", &format!("/memories/{}", m.id), None).await;
    assert_eq!(s, StatusCode::OK);
    let page = page.as_str().unwrap();
    assert!(
        page.contains("<tr><th>trigger_at</th><td>—</td></tr>"),
        "归零后 trigger_at 渲 —：{page}"
    );
    assert!(
        page.contains("<tr><th>fired_at</th><td>—</td></tr>"),
        "归零后 fired_at 渲 —：{page}"
    );

    // 普通记忆对照：两行恒 `—`（零漂移对照——无触发键的行不呈现值）
    let plain = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: None,
            body: "UI 对照用的普通记忆正文".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();
    let (s, page) = req(&app, "GET", &format!("/memories/{}", plain.id), None).await;
    assert_eq!(s, StatusCode::OK);
    let page = page.as_str().unwrap();
    assert!(
        page.contains("<tr><th>trigger_at</th><td>—</td></tr>")
            && page.contains("<tr><th>fired_at</th><td>—</td></tr>"),
        "普通记忆两行渲 —：{page}"
    );
}

/// ⑧（T7，spec §六）：GET /api/due——到期目录路由（CLI `index --due` 经
/// RestBackend 中继的数据源）。数据语义：窗口谓词（超窗出局）/ ack 出局
/// / scope 段过滤 / 无鉴权态自由路径全库 / `window_secs` 覆盖 / 空串
/// scope 400（R-FU-2 严格式）/ 升序（fired_at ASC——最老先呈现）。
/// 无鉴权态（state_with）锁数据面；scope reader 门沿 list_memories 同源
/// 实现由该端点测试族承担。
#[tokio::test]
async fn rest_due_list_route_semantics() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    // 种子 + fire（fired_at = 入参时刻——窗口观测锚，相对墙钟 30 分钟级
    // 边距；handler 的 now 服务端墙钟取，stats handler 同形态）
    let w1 = seed_trigger_row(
        &lt,
        "personal:hjx",
        "两小时前触发的路由用到期行正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    let w2 = seed_trigger_row(
        &lt,
        "personal:hjx",
        "半小时前触发的路由用到期行正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    let old = seed_trigger_row(
        &lt,
        "personal:hjx",
        "二十五小时前触发的路由用到期行正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    let acked = seed_trigger_row(
        &lt,
        "personal:hjx",
        "已消费确认的路由用到期行正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    let other = seed_trigger_row(
        &lt,
        "personal:other",
        "他人库窗口内的路由用到期行正文",
        "2020-01-01T00:00:00Z",
    )
    .await;
    let ts = |m: i64| {
        (chrono::Utc::now() + chrono::Duration::minutes(m))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    };
    for (id, at) in [
        (&w1.id, ts(-120)),
        (&w2.id, ts(-30)),
        (&old.id, ts(-1500)),
        (&acked.id, ts(-30)),
        (&other.id, ts(-20)),
    ] {
        lt.store
            .fire_due_triggers(std::slice::from_ref(id), &at)
            .await
            .unwrap();
    }
    lt.store
        .ack_trigger(&acked.id, "t7-route-acker")
        .await
        .unwrap();
    let ids = |v: &serde_json::Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap().to_string())
            .collect()
    };

    // scope 过滤 + 24h 缺省窗口：恰 w1/w2（升序——最老先呈现）
    let (s, v) = req(&app, "GET", "/api/due?scope=personal%3Ahjx", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        ids(&v),
        vec![w1.id.clone(), w2.id.clone()],
        "窗口内本人库行升序：{v}"
    );
    // DTO 读键在场（trigger_at 归一 + fired_at 落账——render 消费面）
    assert_eq!(
        v[0]["trigger_at"],
        serde_json::json!("2020-01-01T00:00:00.000000000Z"),
        "trigger_at 读键归一呈现：{v}"
    );
    assert!(
        v[0]["fired_at"].as_str().is_some(),
        "fired_at 读键在场：{v}"
    );

    // window_secs 覆盖（1h）：w1（2h 前触发）出局
    let (s, v) = req(
        &app,
        "GET",
        "/api/due?scope=personal%3Ahjx&window_secs=3600",
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), vec![w2.id.clone()], "窗口收窄后超窗行出局：{v}");

    // 无 scope（无鉴权态自由路径全库）：他人库行入列（ack/超窗仍出局）
    let (s, v) = req(&app, "GET", "/api/due", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        ids(&v),
        vec![w1.id.clone(), w2.id.clone(), other.id.clone()],
        "无 scope = 全库（升序）：{v}"
    );

    // 空串 scope → 400（R-FU-2 严格式——过滤参数只有省略一种免过滤形态）
    let (s, v) = req(&app, "GET", "/api/due?scope=", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "空串 scope 400：{v}");
}
