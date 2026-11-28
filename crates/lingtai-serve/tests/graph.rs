//! M23（spec §12.19）T3 集成测试：`GET /api/graph` 邻域查询面 + `GET /graph`
//! SVG 邻域页（TDD Step 1，先于实现；oneshot 驱动真实 router）。
//!
//! 计划七项：①正常邻域（含缺省 hops=1 与 hops=2）②hops 越界/非数字
//! 400（非数字 = T4 携带补测，axum 提取器拒绝）③seed
//! 悬空 404（R-M23-9：handler 查表判定，与图后端解耦）④ACL——scope 级
//! denied 403 + 行级 fail-closed（**绕过写入校验直插跨 scope 边**构造
//! 「漂移数据」：不可见节点与其边逐边断言不外泄；UI 面另有种子本体的
//! reader 门——本页渲染种子标题，越权 403）⑤scope 过滤参数⑥SVG 页
//! （两环布局节点数、边深浅/线宽映射 weight、href 形态、**SVG escape**
//! ——title 含 `<script>` 的记忆不外泄原文）⑦缺省 relational 配置全功能。
//!
//! 全文件跑在**缺省 relational 配置**（`Lingtai::open` SQLite + 门面缺省
//! 挂 RelationalGraph）：测试项⑦的等价口径——R-M23-7 三环境
//! （sqlite / PG+relational / PG+age）中 serve 侧形态即此；PG/AGE 两路
//! 的后端等价由 core T2 双容器用例锁定，handler 经
//! [`lingtai_core::Lingtai::graph_neighborhood`] 门面与图后端解耦。

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_core::Lingtai;
use lingtai_core::backend::NewEdge;
use lingtai_core::model::{MemoryStatus, MemoryType, NewMemory};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::{AppState, build_router};
use tower::ServiceExt;

/// 测试④多用户 router 的 bootstrap 超管 token（common 夹具入参）。
const BOOTSTRAP: &str = "tok-t3-graph-bootstrap";

/// 测试数据目录守卫（同 tests/serve.rs：tantivy 收尾线程异步，小步重试清理）。
struct DataDir {
    inner: Option<tempfile::TempDir>,
}

impl DataDir {
    fn new() -> DataDir {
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

/// 无鉴权起服（多数用例；scope 归一回退 `personal:default`——index_view
/// 同款缺省）。
fn graph_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    AppState {
        lt,
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
    }
}

/// 直落一条记忆（语义条目正文 ≥10 字符校验），返回 id。
async fn add_mem(lt: &Lingtai, scope: &str, title: &str, status: MemoryStatus) -> String {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: Some(title.into()),
        body: format!("{title} 的正文（语义条目至少十个字符）"),
        confidence: 0.7,
        status,
        tags: vec![],
        sources: vec![],
        expires_at: None,
    })
    .await
    .unwrap()
    .id
}

/// 同 src 边集全换（replace_edges 语义：先删触达 src 的全部边再插新集——
/// 调用方保证每个节点的批含其**完整**邻接，先前共享边在后续批中重声明）。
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

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    serde_json::from_str(&body_string(resp).await).unwrap()
}

/// 以 bootstrap 超管经 `POST /api/users` 建号取 token（生产链路，
/// acl_matrix 同款）。
async fn create_user(app: &axum::Router, username: &str) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/users")
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{username}","is_admin":false}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED, "bootstrap 建号应 201");
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    v["token"].as_str().expect("建号响应含 token").to_string()
}

/// 响应节点按 id 索引（断言用）。
fn nodes_by_id(v: &serde_json::Value) -> HashMap<String, &serde_json::Value> {
    v["nodes"]
        .as_array()
        .expect("nodes 数组")
        .iter()
        .map(|n| (n["id"].as_str().expect("id").to_string(), n))
        .collect()
}

// ---- ①正常邻域（缺省 hops=1 与 hops=2）----

#[tokio::test]
async fn graph_api_neighborhood_default_and_two_hops() {
    let dir = DataDir::new();
    let state = graph_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    let s = add_mem(&lt, "personal:default", "种子记忆", MemoryStatus::Active).await;
    let a = add_mem(&lt, "personal:default", "甲邻居", MemoryStatus::Pending).await;
    let b = add_mem(&lt, "personal:default", "乙邻居", MemoryStatus::Active).await;
    let c = add_mem(&lt, "personal:default", "孤点无关联", MemoryStatus::Active).await;
    let d = add_mem(&lt, "personal:default", "二跳点", MemoryStatus::Active).await;
    // 边集：S–A(0.9)、S–B(0.25)；A–B(0.6)、A–D(0.5)（D 仅 2 跳可达）。
    // replace_edges 先删触达边——A 的批重声明 S（共享边）。
    set_edges(&lt, &s, &[(&a, 0.9, "rule:knn"), (&b, 0.25, "dream:link")]).await;
    set_edges(
        &lt,
        &a,
        &[
            (&s, 0.9, "rule:knn"),
            (&b, 0.6, "dream:merge"),
            (&d, 0.5, "rule:knn"),
        ],
    )
    .await;

    // 缺省 hops=1：种子 + 两邻居；A–B/A–D 不在（1 跳域外）；孤点 C 不在
    let resp = get(&app, &format!("/api/graph?seed={s}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .starts_with("application/json")
    );
    let v = json_body(resp).await;
    let nodes = nodes_by_id(&v);
    assert_eq!(nodes.len(), 3, "hops=1 节点 = 种子 + 1 跳邻居：{v}");
    for (id, want_title, want_status) in [
        (&s, "种子记忆", "active"),
        (&a, "甲邻居", "pending"),
        (&b, "乙邻居", "active"),
    ] {
        let n = &nodes[id.as_str()];
        assert_eq!(n["title"].as_str(), Some(want_title), "{id} title");
        assert_eq!(n["scope"].as_str(), Some("personal:default"), "{id} scope");
        assert_eq!(
            n["type"].as_str(),
            Some("semantic"),
            "{id} type（wire 键 type）"
        );
        assert_eq!(n["status"].as_str(), Some(want_status), "{id} status");
    }
    assert!(!nodes.contains_key(&c), "孤点不成节点");
    assert!(!nodes.contains_key(&d), "2 跳点在缺省 hops=1 不出现");

    // 边：恰好 S–A、S–B 两条；wire 键 src/dst（canonical 序：字典序小者
    // 为 src）；端点都在节点集内
    let edges = v["edges"].as_array().expect("edges 数组");
    assert_eq!(edges.len(), 2, "1 跳邻域边 = 触达种子的两条：{v}");
    let mut pairs = Vec::new();
    for e in edges {
        let (src, dst) = (
            e["src"].as_str().expect("src（wire 键）"),
            e["dst"].as_str().expect("dst（wire 键）"),
        );
        assert!(
            src < dst,
            "canonical 存储序：字典序小者为 src（{src} < {dst}）"
        );
        assert!(
            nodes.contains_key(src) && nodes.contains_key(dst),
            "边端点都可见"
        );
        pairs.push((src.to_string(), dst.to_string()));
    }
    let sa = if s < a { (&s, &a) } else { (&a, &s) };
    let sb = if s < b { (&s, &b) } else { (&b, &s) };
    assert!(pairs.contains(&(sa.0.clone(), sa.1.clone())), "S–A 边在场");
    assert!(pairs.contains(&(sb.0.clone(), sb.1.clone())), "S–B 边在场");
    // S–A 边的 weight/reason 原样回传
    let sa_e = edges
        .iter()
        .find(|e| {
            let (x, y) = (e["src"].as_str().unwrap(), e["dst"].as_str().unwrap());
            (x, y) == (sa.0.as_str(), sa.1.as_str())
        })
        .unwrap();
    assert_eq!(sa_e["weight"].as_f64(), Some(0.9));
    assert_eq!(sa_e["reason"].as_str(), Some("rule:knn"));

    // hops=2：加入 D 与 A–B/A–D 边；孤点 C 仍不在
    let resp = get(&app, &format!("/api/graph?seed={s}&hops=2")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let nodes = nodes_by_id(&v);
    assert_eq!(nodes.len(), 4, "hops=2 = 种子 + 1 跳 + 2 跳：{v}");
    assert!(nodes.contains_key(&d), "2 跳点 D 在场");
    assert!(!nodes.contains_key(&c), "孤点仍不成节点");
    assert_eq!(v["edges"].as_array().unwrap().len(), 4, "含 A–B/A–D 诱导边");
}

// ---- ②hops 越界/非数字 400 ----

#[tokio::test]
async fn graph_api_hops_out_of_range_rejected() {
    let dir = DataDir::new();
    let state = graph_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);
    let s = add_mem(&lt, "personal:default", "种子", MemoryStatus::Active).await;

    for bad in ["0", "3", "99"] {
        let resp = get(&app, &format!("/api/graph?seed={s}&hops={bad}")).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "hops={bad} 应 400");
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().unwrap().contains("hops"),
            "错误文案点名 hops：{v}"
        );
    }
    // 非数字/小数/负数：axum Query 提取器对 u32 反序列化失败 → 400
    // （T3 评审 Minor 携带补测——与越界同码，body 为提取器拒绝页非 JSON）
    for bad in ["abc", "1.5", "-1", "1e2"] {
        let resp = get(&app, &format!("/api/graph?seed={s}&hops={bad}")).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "hops={bad} 应 400");
    }
    // UI 面同款（/graph 页 hops 非数字 → 400 HTML 页路径之前的提取器拒绝）
    let resp = get(&app, &format!("/graph?seed={s}&hops=abc")).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    // 缺 seed 参数：axum 提取器 400（seed 为必填）
    let resp = get(&app, "/api/graph").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ---- ③seed 悬空 404（R-M23-9：查表判定）----

#[tokio::test]
async fn graph_api_seed_missing_404() {
    let dir = DataDir::new();
    let app = build_router(graph_state(dir.path()));

    let resp = get(&app, "/api/graph?seed=01NOPE").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("not found"),
        "404 文案含 not found：{v}"
    );
}

// ---- ④ACL：scope 级 denied 403 + 行级 fail-closed（逐边核）----

#[tokio::test]
async fn graph_api_acl_denied_and_row_level_fail_closed() {
    let dir = DataDir::new();
    let (app, lt) = common::authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, "bob").await;
    let root = {
        // bootstrap 本身即超管 token（身份表入参）
        let resp = get_bearer(&app, "/api/users", BOOTSTRAP).await;
        assert_eq!(resp.status(), StatusCode::OK);
        BOOTSTRAP.to_string()
    };

    // team:x：S–A；personal:alice：P（bob 不可见）
    let s = add_mem(&lt, "team:x", "图种子", MemoryStatus::Active).await;
    let a = add_mem(&lt, "team:x", "可见邻居", MemoryStatus::Active).await;
    let p = add_mem(&lt, "personal:alice", "私有条目", MemoryStatus::Active).await;
    set_edges(&lt, &s, &[(&a, 0.8, "rule:knn")]).await;

    // 「漂移数据」：绕过写入校验（ensure_edge_scopes）直插跨 scope 边
    // S–P——图后端 only_scope 与 handler 行级视图两道防线面对的真实威胁
    // 形态（行级 fail-closed 的逐边断言面）
    {
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        let (x, y) = if s < p {
            (s.clone(), p.clone())
        } else {
            (p.clone(), s.clone())
        };
        conn.execute(
            "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
             VALUES (?1, ?2, 0.9, 'drift:cross-scope', '2026-01-01T00:00:00Z')",
            rusqlite::params![x, y],
        )
        .unwrap();
    }

    // scope 级 denied：bob 对 personal:alice 无任何角色 → 403（Denial 同款）
    let resp = get_bearer(
        &app,
        &format!("/api/graph?seed={s}&scope=personal:alice"),
        &bob,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let v = json_body(resp).await;
    assert_eq!(
        v["error"].as_str(),
        Some("forbidden for scope personal:alice as reader"),
        "403 同款形状：{v}"
    );

    // 行级 fail-closed：bob（普通用户）查 team:x——跨 scope 漂移边在库，
    // P 与其边不得外泄（逐边核）
    let resp = get_bearer(&app, &format!("/api/graph?seed={s}&scope=team:x"), &bob).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let nodes = nodes_by_id(&v);
    assert_eq!(nodes.len(), 2, "种子 + 可见邻居：{v}");
    assert!(!nodes.contains_key(&p), "不可见节点 P 不出现");
    for e in v["edges"].as_array().unwrap() {
        let (src, dst) = (
            e["src"].as_str().unwrap().to_string(),
            e["dst"].as_str().unwrap().to_string(),
        );
        assert!(
            nodes.contains_key(&src) && nodes.contains_key(&dst),
            "边端点必须都在可见节点集：{src}–{dst}"
        );
        assert!(src != p && dst != p, "不可见节点的边不外泄：{src}–{dst}");
    }

    // UI 种子门（本页渲染种子本体——bob 对 P 的 scope 无 reader → 403 页）
    let resp = get_bearer(&app, &format!("/graph?seed={p}"), &bob).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let page = body_string(resp).await;
    assert!(page.contains("403"), "UI 403 页：{page}");

    // 超管旁路：同查询全通（P 经显式 scope 可见）
    let resp = get_bearer(
        &app,
        &format!("/api/graph?seed={s}&scope=personal:alice"),
        &root,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let nodes = nodes_by_id(&v);
    assert_eq!(
        nodes.len(),
        1,
        "漂移边端点 P（S 属 team:x 被 only_scope 滤）：{v}"
    );
    assert!(nodes.contains_key(&p));
}

// ---- ⑤scope 过滤参数 ----

#[tokio::test]
async fn graph_api_scope_filter_parameter() {
    let dir = DataDir::new();
    let state = graph_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    let s = add_mem(&lt, "team:x", "X 队条目", MemoryStatus::Active).await;
    let a = add_mem(&lt, "team:x", "X 队邻居", MemoryStatus::Active).await;
    let y1 = add_mem(&lt, "team:y", "Y 队条目", MemoryStatus::Active).await;
    let y2 = add_mem(&lt, "team:y", "Y 队邻居", MemoryStatus::Active).await;
    set_edges(&lt, &s, &[(&a, 0.7, "rule:knn")]).await;
    set_edges(&lt, &y1, &[(&y2, 0.6, "dream:link")]).await;

    // scope=team:x：S 邻域照常
    let resp = get(&app, &format!("/api/graph?seed={s}&scope=team:x")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let nodes = nodes_by_id(&v);
    assert_eq!(nodes.len(), 2);
    assert!(nodes.contains_key(&s) && nodes.contains_key(&a));

    // scope=team:y：种子存在（非 404）但 team:x 邻域被 only_scope 全滤
    // （边不跨 scope——R-M21-5 写入纪律），空集 200
    let resp = get(&app, &format!("/api/graph?seed={s}&scope=team:y")).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "scope 不符是过滤而非 404/403"
    );
    let v = json_body(resp).await;
    assert_eq!(
        (
            v["nodes"].as_array().unwrap().len(),
            v["edges"].as_array().unwrap().len()
        ),
        (0, 0),
        "only_scope 过滤后空集：{v}"
    );
}

// ---- ⑥SVG 邻域页：两环布局 / weight 映射 / href / escape ----

#[tokio::test]
async fn graph_svg_page_rings_weight_href_and_escape() {
    let dir = DataDir::new();
    let state = graph_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    // 恶意标题：SVG 注入面（<script> 与引号）
    let evil = "种子<script>alert(\"x\")</script>";
    let s = add_mem(&lt, "personal:default", evil, MemoryStatus::Active).await;
    let a = add_mem(&lt, "personal:default", "甲邻居", MemoryStatus::Active).await;
    let b = add_mem(
        &lt,
        "personal:default",
        "乙邻居超长标题需要截断处理才行",
        MemoryStatus::Active,
    )
    .await;
    let d = add_mem(&lt, "personal:default", "二跳点", MemoryStatus::Active).await;
    set_edges(
        &lt,
        &s,
        &[(&a, 1.0, "rule:knn"), (&b, 0.25, "dream:link <b>&'注入'")],
    )
    .await;
    set_edges(
        &lt,
        &a,
        &[
            (&s, 1.0, "rule:knn"),
            (&b, 0.6, "dream:merge"),
            (&d, 0.5, "rule:knn"),
        ],
    )
    .await;

    let resp = get(&app, &format!("/graph?seed={s}&hops=2")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .starts_with("text/html")
    );
    let page = body_string(resp).await;

    // SVG 骨架与两环节点数：hop0=种子 1、hop1=2、hop2=1
    assert!(page.contains("<svg"), "页面内嵌 SVG：{page}");
    assert_eq!(page.matches("data-hop=\"0\"").count(), 1, "种子唯一");
    assert_eq!(page.matches("data-hop=\"1\"").count(), 2, "1 跳内环 2 节点");
    assert_eq!(page.matches("data-hop=\"2\"").count(), 1, "2 跳外环 1 节点");
    // 种子居中（布局原点）
    assert!(page.contains("data-hop=\"0\" transform=\"translate(0.0,0.0)\""));
    // 4 节点 4 边
    assert_eq!(page.matches("class=\"node\"").count(), 4);
    assert_eq!(page.matches("<line ").count(), 4);

    // 边深浅/线宽映射 weight（纯函数确定性形态）：w=1.0 → 4.00/0.90；
    // w=0.25 → 1.75/0.41（重边更粗更深）
    assert!(page.contains("stroke-width=\"4.00\""));
    assert!(page.contains("stroke-opacity=\"0.90\""));
    assert!(page.contains("stroke-width=\"1.75\""));
    assert!(page.contains("stroke-opacity=\"0.41\""));

    // href 形态：点击=该节点为新种子（& 经属性转义为 &amp;）
    for id in [&a, &b, &d] {
        assert!(
            page.contains(&format!("href=\"/graph?seed={id}&amp;hops=2\"")),
            "节点 {id} 的 href 为新种子链接"
        );
    }
    assert!(page.contains(&format!("href=\"/graph?seed={s}&amp;hops=2\"")));

    // SVG escape：恶意标题不外泄原文（& < > " ' 全转义）；页面零 JS
    assert!(!page.contains("<script"), "零 JS 且无注入原文");
    assert!(page.contains("&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;"));
    // reason 悬停 <title> 同样转义
    assert!(page.contains("dream:link &lt;b&gt;&amp;&#39;注入&#39;"));

    // 截断：超长标题的可见 label 按字符截断 + 省略号（GRAPH_TITLE_MAX=12）；
    // 完整标题只进 <title> 悬停提示（后随 scope 元数据，不作元素文本）
    assert!(
        page.contains("乙邻居超长标题需要截断处…"),
        "长标题截断：{page}"
    );
    assert!(
        !page.contains(">乙邻居超长标题需要截断处理才行<"),
        "完整标题不作可见元素文本（只在 <title> 提示里）"
    );
    assert!(page.contains("乙邻居超长标题需要截断处理才行 · personal:default"));
}

// ---- ⑦缺省 relational 配置：API→UI 全功能（点击式回游）----

#[tokio::test]
async fn graph_default_config_api_ui_roundtrip() {
    let dir = DataDir::new();
    let state = graph_state(dir.path());
    let lt = Arc::clone(&state.lt);
    let app = build_router(state);

    // 缺省配置（无 graph_backend 键 = relational）下建图：S–A–B 链
    let s = add_mem(&lt, "personal:default", "链头", MemoryStatus::Active).await;
    let a = add_mem(&lt, "personal:default", "链中", MemoryStatus::Active).await;
    let b = add_mem(&lt, "personal:default", "链尾", MemoryStatus::Active).await;
    set_edges(&lt, &s, &[(&a, 0.8, "rule:knn")]).await;
    set_edges(&lt, &a, &[(&s, 0.8, "rule:knn"), (&b, 0.7, "dream:link")]).await;

    // API 可用：取 S 的 1 跳邻域
    let resp = get(&app, &format!("/api/graph?seed={s}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(nodes_by_id(&v).len(), 2);

    // 模拟点击 href：以邻居 A 为新种子打开 SVG 页——A 居中（hop0）
    let resp = get(&app, &format!("/graph?seed={a}&hops=2")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("data-hop=\"0\""), "A 为种子居中");
    assert!(page.contains("data-hop=\"1\""), "S/B 内环");
    assert!(page.contains("链中"));

    // 缺 seed 的引导页（200 + 零 JS GET 表单）
    let resp = get(&app, "/graph").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("name=\"seed\""), "引导页给 seed 输入表单");
}
