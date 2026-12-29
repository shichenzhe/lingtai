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

/// 审计位按值筛选（`payload=<key>=<value>`，可重复、多条 AND）：真 / 假 / 空（JSON null
/// 与键缺席同读数）/ `!null` / 文本精确等值各回该回的行，`total` 与窗口同栈，与 kind /
/// 分页叠加；坏键 / 坏值（含控制字符）/ 缺 `=` / 重复键 / 超条数上限各 400；门不变
/// （非超管带 payload 照样 403）。播种：4 行 edit_applied + 1 行异 kind 带同样的键
/// （at 交错 sleep 2ms）。
#[tokio::test]
async fn audit_payload_filter_matches_values_and_rejects_malformed() {
    // ---- 门不变：非超管带 payload 照样 403（建号副作用不进下面的播种实例）----
    {
        let dir = DataDir::new();
        let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
        let probe = bearer(&app, BOOTSTRAP, "/api/audit?payload=target_pinned=true").await;
        assert_eq!(
            probe.status(),
            StatusCode::OK,
            "超管带 payload 应 200：{}",
            String::from_utf8(
                axum::body::to_bytes(probe.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec()
            )
            .unwrap()
        );
        let user_tok = create_user_via_api(&app, BOOTSTRAP, "norman", false).await;
        assert_eq!(
            bearer(&app, &user_tok, "/api/audit?payload=target_pinned=true")
                .await
                .status(),
            StatusCode::FORBIDDEN,
            "非超管带 payload 应 403"
        );
        assert_eq!(
            req(&app, "GET", "/api/audit?payload=target_pinned=true", &[])
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
            "未鉴权带 payload 应 401"
        );
    }

    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let corpus: [(&str, serde_json::Value); 5] = [
        (
            "memory.edit_applied",
            serde_json::json!({"i": 0, "target_pinned": true, "expected_target_pinned": false, "reason": "manual"}),
        ),
        (
            "memory.edit_applied",
            serde_json::json!({"i": 1, "target_pinned": false, "expected_target_pinned": true, "reason": "auto"}),
        ),
        (
            "memory.edit_applied",
            serde_json::json!({"i": 2, "target_pinned": false, "expected_target_pinned": null}),
        ),
        ("memory.edit_applied", serde_json::json!({"i": 3})),
        (
            "memories.added",
            serde_json::json!({"i": 4, "target_pinned": true}),
        ),
    ];
    for (kind, payload) in &corpus {
        lt.store
            .append_event(&NewEvent {
                kind: kind.to_string(),
                actor: "human:root".to_string(),
                payload: payload.clone(),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let seq = |v: &serde_json::Value| -> Vec<i64> {
        v["events"]
            .as_array()
            .expect("events 数组")
            .iter()
            .map(|e| e["payload"]["i"].as_i64().unwrap())
            .collect()
    };
    // 带 /api/audit 前缀的超管 GET（查询串含 payload 线值）
    async fn get(app: &axum::Router, q: &str) -> axum::http::Response<Body> {
        bearer(app, BOOTSTRAP, &format!("/api/audit{q}")).await
    }

    // ---- 真：只回键为真的 edit_applied 行（异 kind 的 i4 不进；字符串 / 数字形态由 store 面钉）----
    let v =
        json_body(get(&app, "?kind=memory.edit_applied&payload=target_pinned=true").await).await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![0], Some(1)),
        "真：{v}"
    );
    // ---- 假 ----
    let v = json_body(
        get(
            &app,
            "?kind=memory.edit_applied&payload=target_pinned=false",
        )
        .await,
    )
    .await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![2, 1], Some(2)),
        "假（at DESC）：{v}"
    );
    // ---- 不带 kind：异 kind 同键为真的行也回 ----
    let v = json_body(get(&app, "?payload=target_pinned=true").await).await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![4, 0], Some(2)),
        "无 kind：{v}"
    );
    // ---- 空：JSON null 与键缺席的行都回 ----
    let v = json_body(
        get(
            &app,
            "?kind=memory.edit_applied&payload=expected_target_pinned=null",
        )
        .await,
    )
    .await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![3, 2], Some(2)),
        "空（JSON null + 键缺席）：{v}"
    );
    // ---- !null：其余（`!` 原样与 %21 编码两种写法同义）----
    for q in [
        "?kind=memory.edit_applied&payload=expected_target_pinned=!null",
        "?kind=memory.edit_applied&payload=expected_target_pinned=%21null",
    ] {
        let v = json_body(get(&app, q).await).await;
        assert_eq!(
            (seq(&v), v["total"].as_u64()),
            (vec![1, 0], Some(2)),
            "!null（{q}）：{v}"
        );
    }
    // ---- 文本精确等值（带空格的文本）；没有的文本 → 空 ----
    let v = json_body(get(&app, "?payload=reason=manual").await).await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![0], Some(1)),
        "文本等值：{v}"
    );
    let v = json_body(get(&app, "?payload=reason=MANUAL").await).await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![], Some(0)),
        "文本大小写精确：{v}"
    );
    // ---- 多条 AND ----
    let v = json_body(
        get(
            &app,
            "?payload=expected_target_pinned=!null&payload=target_pinned=false",
        )
        .await,
    )
    .await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![1], Some(1)),
        "两条 payload AND：{v}"
    );
    // ---- 与分页叠加：窗口 1 行、total 仍是过滤后的 2 ----
    let v = json_body(
        get(
            &app,
            "?kind=memory.edit_applied&payload=expected_target_pinned=!null&limit=1&offset=1",
        )
        .await,
    )
    .await;
    assert_eq!(
        (seq(&v), v["total"].as_u64()),
        (vec![0], Some(2)),
        "payload 与分页同栈：{v}"
    );
    // ---- 400 面 ----
    let mut over = String::from("?");
    for i in 0..65 {
        over.push_str(&format!("payload=k{i}=true&"));
    }
    for (q, why) in [
        ("?payload=target_pinned", "缺 ="),
        ("?payload=a.b=true", "坏键（点）"),
        ("?payload=1abc=true", "坏键（数字起头）"),
        ("?payload=target_pinned=!true", "坏值（! 起头不是 !null）"),
        (
            "?payload=target_pinned=%00",
            "坏值（NUL——PG 的 text 参数不可含）",
        ),
        ("?payload=reason=a%09b", "坏值（制表符）"),
        ("?payload=reason=a%0Ab", "坏值（换行）"),
        (
            "?payload=target_pinned=true&payload=target_pinned=false",
            "重复键",
        ),
        ("?kind=bogus&payload=target_pinned=true", "kind 白名单照旧"),
        (over.as_str(), "超条数上限"),
    ] {
        let resp = get(&app, q).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{why} 应 400：{q}");
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().is_some_and(|e| !e.is_empty()),
            "{why} 的 400 带文案：{v}"
        );
    }
    // 控制字符那几条是解析器拒的（不是库报错 500、也不是别的 400）：文案点名原因
    let v = json_body(get(&app, "?payload=target_pinned=%00").await).await;
    assert!(
        v["error"]
            .as_str()
            .is_some_and(|e| e.contains("control characters")),
        "NUL 值的 400 文案点名控制字符：{v}"
    );
}
