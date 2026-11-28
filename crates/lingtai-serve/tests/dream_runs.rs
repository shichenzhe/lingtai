//! `GET /api/dream/runs` + `GET /api/dream/runs/{id}`（M86 A4，T5）行为
//! 测试——dream runs 只读观测面：
//! 1. 聚合：events 按 dream.* 倒序按 payload `run_id` 聚合成 run 行
//!    （两 run 各自聚合、最新 run 在前、passes 时间升序带全 payload、
//!    started_at/ended_at 首尾对齐）；
//! 2. legacy 桶：无 run_id 的 dream.* 事件省略（A4 前历史事件——不造
//!    伪 run，裁定记 T5 报告）；非 dream 前缀事件（memories.approved
//!    虽带 run_id）不进聚合面；
//! 3. limit：缺省 20 / `?limit=1` 取最新 1 run / `?limit=0` 钳 1；
//! 4. 明细：已知 run 全行 / 未知 id 404。
//!
//! 门形态沿 /api/stats（M9-T3 已认证全局门——handler 无逐 scope 判定，
//! 无鉴权测试 router 同形态直 hit）。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::Lingtai;
use lingtai_core::model::NewEvent;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::l0::GenState;
use lingtai_serve::{AppState, build_router};
use serde_json::json;
use tower::ServiceExt;

const RUN_A: &str = "01jdreamrunaaaaaaaaaaaaaaaa0";
const RUN_B: &str = "01jdreamrunbbbbbbbbbbbbbbbb0";

/// 测试数据目录守卫（conflicts.rs 同款：tantivy 异步收尾会让一次性
/// remove_dir_all 撞 ENOTEMPTY——小步重试清理）。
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
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

/// 无鉴权模式 router（conflicts.rs 同款）。
fn noauth_router(lt: &Arc<Lingtai>) -> axum::Router {
    let state = AppState {
        lt: Arc::clone(lt),
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: GenState::default(),
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
        mcp: MemServer {
            backend: Arc::new(DirectBackend::with_defaults(Arc::clone(lt))),
            default_scope: "personal:default".into(),
        },
    };
    build_router(state)
}

/// dream 事件播种（隔 2ms 保证 at 严格递增——期望不依赖平手次序，
/// events_by_kind 双后端用例同手法）。
async fn dream_ev(lt: &Lingtai, kind: &str, run: Option<&str>, marker: i64) {
    let mut payload = json!({"marker": marker});
    if let Some(r) = run {
        payload["run_id"] = json!(r);
    }
    lt.store
        .append_event(&NewEvent {
            kind: kind.into(),
            actor: "dream".into(),
            payload,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
}

async fn get(app: &axum::Router, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// 播种两 run + legacy 无键行 + 异前缀带键行：
/// run-a（encode m1 → decay m2）→ legacy link m3 → run-b（encode m4 →
/// decay m5）→ approved（run-a，m6——非 dream 前缀不进聚合面）。
async fn seed(lt: &Lingtai) {
    dream_ev(lt, "dream.encode", Some(RUN_A), 1).await;
    dream_ev(lt, "dream.decay", Some(RUN_A), 2).await;
    dream_ev(lt, "dream.link", None, 3).await;
    dream_ev(lt, "dream.encode", Some(RUN_B), 4).await;
    dream_ev(lt, "dream.decay", Some(RUN_B), 5).await;
    dream_ev(lt, "memories.approved", Some(RUN_A), 6).await;
}

/// 聚合 + legacy 省略 + 倒序 + 行内形状。
#[tokio::test]
async fn dream_runs_list_aggregates_by_run() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = noauth_router(&lt);
    seed(&lt).await;

    let resp = get(&app, "/api/dream/runs").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 2, "两 run 各自聚合；legacy 与异前缀不造行");

    // 最新 run（run-b）在前
    let b = &rows[0];
    assert_eq!(b["run_id"], json!(RUN_B));
    assert_eq!(b["pass_count"], json!(2));
    let passes = b["passes"].as_array().unwrap();
    assert_eq!(passes.len(), 2);
    assert_eq!(passes[0]["kind"], json!("dream.encode"), "passes 时间升序");
    assert_eq!(passes[0]["payload"]["marker"], json!(4));
    assert_eq!(passes[1]["kind"], json!("dream.decay"));
    assert_eq!(passes[1]["payload"]["marker"], json!(5));
    // started_at/ended_at 与首尾 pass 对齐
    assert_eq!(b["started_at"], passes[0]["at"]);
    assert_eq!(b["ended_at"], passes[1]["at"]);

    // 次 run（run-a）在后
    let a = &rows[1];
    assert_eq!(a["run_id"], json!(RUN_A));
    assert_eq!(a["pass_count"], json!(2));
    assert_eq!(a["passes"][0]["payload"]["marker"], json!(1));
    assert_eq!(a["passes"][1]["payload"]["marker"], json!(2));
    // run-b 晚于 run-a（事件时间序）
    assert!(
        b["started_at"].as_str().unwrap() > a["started_at"].as_str().unwrap(),
        "倒序：最新 run 在前"
    );
}

/// limit：`?limit=1` 取最新 1 run；`?limit=0` 钳 1（conflicts 面同款
/// clamp(1, 100)）。
#[tokio::test]
async fn dream_runs_limit_clamps() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = noauth_router(&lt);
    seed(&lt).await;

    for uri in ["/api/dream/runs?limit=1", "/api/dream/runs?limit=0"] {
        let resp = get(&app, uri).await;
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        let v = json_body(resp).await;
        let rows = v.as_array().unwrap();
        assert_eq!(rows.len(), 1, "{uri}：钳 1 → 只剩最新 run");
        assert_eq!(rows[0]["run_id"], json!(RUN_B));
    }
}

/// 明细：已知 run 全行；未知 id 404。
#[tokio::test]
async fn dream_run_detail_and_unknown_404() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = noauth_router(&lt);
    seed(&lt).await;

    let resp = get(&app, &format!("/api/dream/runs/{RUN_A}")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["run_id"], json!(RUN_A));
    assert_eq!(v["pass_count"], json!(2));
    assert_eq!(v["passes"][0]["payload"]["marker"], json!(1));
    assert_eq!(v["passes"][1]["payload"]["marker"], json!(2));

    let resp = get(&app, "/api/dream/runs/01jnosuchrun00000000000000").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("01jnosuchrun"),
        "404 体带指认"
    );
}

/// 空库：列表空数组（非 404——观测面空态）；明细仍 404。
#[tokio::test]
async fn dream_runs_empty_state() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = noauth_router(&lt);

    let resp = get(&app, "/api/dream/runs").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await, json!([]));
    let resp = get(&app, "/api/dream/runs/01jnosuchrun00000000000000").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
