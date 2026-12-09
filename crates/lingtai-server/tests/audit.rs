//! M115 审计浏览集成测试（R8-C Task 2）：`GET /api/audit` 三态门
//! （未鉴权 401 / 非超管 403 / 超管 200）、kind 白名单闭集（非法
//! 400）、过滤栈（kind 单/多值、actor 精确、since/until 半开区间）、
//! 分页（limit/offset 窗口与 total 解耦）、全量 payload 语义锚
//! （非投影）、at DESC 排序。
//!
//! store 层双后端等价在 lingtai-store 参数化用例锁定
//! （dual_tests/events.rs），此处 sqlite 走生产全链。

mod common;

use common::{DataDir, authed_test_app, create_user_via_api};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_types::model::NewEvent;
use tower::ServiceExt;

/// bootstrap 超管 token（各测试文件的 BOOTSTRAP 常量值互不相同铁则）。
const BOOTSTRAP: &str = "tok-m115-audit-b1";

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(k.as_str(), v.as_str());
    }
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn bearer(app: &axum::Router, token: &str, uri: &str) -> axum::http::Response<Body> {
    req(
        app,
        "GET",
        uri,
        &[("authorization".to_string(), format!("Bearer {token}"))],
    )
    .await
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// 端点门 + 白名单 + 过滤 + 分页 + payload 完整性 + 排序全链：
/// 空库 kinds facet 全集 → 播种 6 行（3 kind × 2 actor，at 交错互异
/// ——round7 铁则播种间 sleep 2ms）→ 逐过滤臂断言。行标记读 payload
/// 的 `i`（播种序），at 交错由 sleep 保证互异、since 用读回值动态断言。
#[tokio::test]
async fn audit_gates_whitelist_filter_paging_total() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // ---- 三态门 ----
    // 超管空库首查（建号前——POST /api/users 会落 user.created 审计行，
    // 空态断言必须先于建号）：200 + events 空 + total=0 + kinds facet 全集
    assert_eq!(
        req(&app, "GET", "/api/audit", &[]).await.status(),
        StatusCode::UNAUTHORIZED,
        "未鉴权应 401"
    );
    let resp = bearer(&app, BOOTSTRAP, "/api/audit").await;
    assert_eq!(resp.status(), StatusCode::OK, "超管应 200");
    let v = json_body(resp).await;
    assert_eq!(v["events"], serde_json::json!([]), "空库 events 空：{v}");
    assert_eq!(v["total"], serde_json::json!(0), "空库 total=0：{v}");
    let kinds = v["kinds"].as_array().expect("kinds facet 数组");
    assert!(
        kinds.len() >= 40,
        "kinds 全集长度 ≥ 40（实得 {}）：{v}",
        kinds.len()
    );
    assert!(
        kinds
            .iter()
            .all(|k| k.as_str().is_some_and(|s| !s.is_empty())),
        "kinds 全为非空字符串"
    );
    // facet 含各域代表（常量面抽检——白名单聚合正确性锚）
    for probe in [
        "memories.approved",
        "dream.encode",
        "user.purged",
        "webhook.skipped",
        "handoff.created",
        "transcripts.purged",
    ] {
        assert!(kinds.iter().any(|k| k == probe), "kinds facet 应含 {probe}");
    }
    // 非超管 → 403（建号副作用 = 一条 user.created 行，播种断言换净库
    // 实例如下文）
    let user_tok = create_user_via_api(&app, BOOTSTRAP, "norman", false).await;
    assert_eq!(
        bearer(&app, &user_tok, "/api/audit").await.status(),
        StatusCode::FORBIDDEN,
        "非超管应 403"
    );

    // ---- 播种断言换净库实例（免 user.created 副作用污染 total/行序）----
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // ---- 播种：3 kind × 2 actor 交错 × at 互异（sleep 2ms）----
    // i 兼作 payload 标记（断言集按 payload["i"] 读行序）
    let corpus = [
        ("dream.encode", "svc"),
        ("memory.feedback", "dream"),
        ("conflicts.opened", "svc"),
        ("dream.encode", "dream"),
        ("memory.feedback", "svc"),
        ("conflicts.opened", "dream"),
    ];
    for (i, (kind, actor)) in corpus.iter().enumerate() {
        lt.store
            .append_event(&NewEvent {
                kind: kind.to_string(),
                actor: actor.to_string(),
                payload: serde_json::json!({
                    "i": i, "zzz_full": 1, "memory_id": "m1",
                }),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    // 行序读子（payload["i"] 列——播种序标记）
    let seq = |v: &serde_json::Value| -> Vec<i64> {
        v["events"]
            .as_array()
            .expect("events 数组")
            .iter()
            .map(|e| e["payload"]["i"].as_i64().unwrap())
            .collect()
    };
    // 行读子（按 full 响应行序取行——at 动态值断言用）
    fn row(v: &serde_json::Value, i: usize) -> &serde_json::Value {
        &v["events"].as_array().expect("events 数组")[i]
    }

    // ---- 无参全量：total=6、行序 at DESC（首行 = 最新播种 i5）----
    let resp = bearer(&app, BOOTSTRAP, "/api/audit").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["total"], serde_json::json!(6), "无参 total=6：{v}");
    assert_eq!(seq(&v), vec![5, 4, 3, 2, 1, 0], "at DESC 行序：{v}");
    // payload 完整性：非投影全量 payload（审计治理面语义锚——
    // /api/events 的白名单投影在此面不适用，zzz_full 白名单外键可见）
    assert_eq!(
        row(&v, 0)["payload"]["zzz_full"],
        serde_json::json!(1),
        "全量 payload 含白名单外键 zzz_full"
    );
    assert_eq!(row(&v, 0)["kind"], serde_json::json!("conflicts.opened"));
    assert_eq!(row(&v, 0)["actor"], serde_json::json!("dream"));
    assert!(
        row(&v, 0)["at"].is_string() && !row(&v, 0)["at"].as_str().unwrap().is_empty(),
        "行携带 at 时间戳"
    );
    let full = v.clone();

    // ---- kind 单值 → 行集同窄 ----
    let resp = bearer(&app, BOOTSTRAP, "/api/audit?kind=dream.encode").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["total"], serde_json::json!(2), "单 kind total：{v}");
    assert_eq!(seq(&v), vec![3, 0], "单 kind 行集：{v}");

    // ---- kind 多值 → 并集 ----
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "/api/audit?kind=dream.encode,conflicts.opened",
    )
    .await;
    let v = json_body(resp).await;
    assert_eq!(v["total"], serde_json::json!(4), "双 kind 并集 total：{v}");
    assert_eq!(seq(&v), vec![5, 3, 2, 0], "双 kind 并集行集：{v}");

    // ---- actor 精确等值 → 单 actor ----
    let resp = bearer(&app, BOOTSTRAP, "/api/audit?actor=dream").await;
    let v = json_body(resp).await;
    assert_eq!(v["total"], serde_json::json!(3), "单 actor total：{v}");
    assert_eq!(seq(&v), vec![5, 3, 1], "actor=dream 行集：{v}");

    // ---- since 含界（半开区间 [since, until) 的下界含）----
    // 第三新 = i3：at >= at(i3) → {i3, i4, i5}（含第三新自身），首行 =
    // 最新 i5，尾行 = i3（含界证据）
    let at3 = row(&full, 2)["at"].as_str().unwrap(); // full 行序 [5,4,3,...]，第 3 行即 i3
    let resp = bearer(&app, BOOTSTRAP, &format!("/api/audit?since={at3}")).await;
    let v = json_body(resp).await;
    assert_eq!(
        v["total"],
        serde_json::json!(3),
        "since=第三新 at total=3：{v}"
    );
    assert_eq!(
        seq(&v),
        vec![5, 4, 3],
        "since 行集（尾行 = 第三新，含界）：{v}"
    );

    // ---- until 不含界（半开区间上界）----
    // until = at(i2)（第四新）：at < at(i2) → {i0, i1}（i2 自身排除）
    let at2 = row(&full, 3)["at"].as_str().unwrap(); // full 第 4 行即 i2
    let resp = bearer(&app, BOOTSTRAP, &format!("/api/audit?until={at2}")).await;
    let v = json_body(resp).await;
    assert_eq!(
        v["total"],
        serde_json::json!(2),
        "until 半开不含界 total：{v}"
    );
    assert_eq!(seq(&v), vec![1, 0], "until 行集（i2 自身被排除）：{v}");

    // ---- 分页窗口位移：limit=2&offset=2 → 窗口 [2..4]，total 恒 6 ----
    let resp = bearer(&app, BOOTSTRAP, "/api/audit?limit=2&offset=2").await;
    let v = json_body(resp).await;
    assert_eq!(v["total"], serde_json::json!(6), "total 与窗口解耦：{v}");
    assert_eq!(
        seq(&v),
        vec![3, 2],
        "offset=2 窗口位移（at DESC 序第 3-4 行）：{v}"
    );

    // ---- 非法入参 400（白名单闭集 / RFC3339 归一）----
    assert_eq!(
        bearer(&app, BOOTSTRAP, "/api/audit?kind=bogus")
            .await
            .status(),
        StatusCode::BAD_REQUEST,
        "未知 kind 应 400"
    );
    assert_eq!(
        bearer(&app, BOOTSTRAP, "/api/audit?since=not-a-date")
            .await
            .status(),
        StatusCode::BAD_REQUEST,
        "非法 RFC3339 应 400"
    );
}

/// limit 缺省 50 钳 [1,200]：limit=0 钳下限 1（单行窗）；limit=999
/// 钳上限 200（空库上不可辨行窗，但钳不炸——状态码读数面）。
#[tokio::test]
async fn audit_limit_clamp() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for i in 0..3u32 {
        lt.store
            .append_event(&NewEvent {
                kind: "dream.encode".into(),
                actor: "svc".into(),
                payload: serde_json::json!({ "n": i }),
            })
            .await
            .unwrap();
    }
    let resp = bearer(&app, BOOTSTRAP, "/api/audit?limit=0").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        v["events"].as_array().expect("events 数组").len(),
        1,
        "limit=0 钳 1：{v}"
    );
    assert_eq!(v["total"], serde_json::json!(3), "钳不改 total：{v}");
    assert_eq!(
        bearer(&app, BOOTSTRAP, "/api/audit?limit=999")
            .await
            .status(),
        StatusCode::OK,
        "limit=999 钳 200 不炸"
    );
}
