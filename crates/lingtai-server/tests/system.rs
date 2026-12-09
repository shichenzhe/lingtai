//! M118 系统观测集成测试（R8-F Task 1）：`GET /api/system/config`
//! 三态门（未鉴权 401 / 非超管 403 / 超管 200）、白名单包络全键
//! 与 secrets 脱敏（值零外泄）；`GET /api/system/backup` 三态门、
//! 快照清单（正式名过滤 / 字典序倒序 / latest_success）与目录缺席
//! 空清单。

mod common;

use std::sync::Arc;

use common::{DataDir, authed_test_app, authed_test_app_with_system, create_user_via_api};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_server::ServeConfig;
use lingtai_server::api::system::SystemConfigView;
use tower::ServiceExt;

/// bootstrap 超管 token（各测试文件的 BOOTSTRAP 常量值互不相同铁则）。
const BOOTSTRAP: &str = "tok-m118-system-b1";

async fn req(app: &axum::Router, method: &str, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn bearer(app: &axum::Router, token: &str, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 构造带 secrets 的测试配置（llm.chat api_key + bootstrap token——
/// 脱敏断言的引子值只在配置里，视图只允许布尔出关）。
fn test_view() -> SystemConfigView {
    let mut cfg = ServeConfig::default();
    cfg.server.auth_token = Some(BOOTSTRAP.into());
    cfg.llm.chat = Some(lingtai_llm::ChatCfg {
        api_key: Some("sk-test-secret-123".into()),
        ..Default::default()
    });
    SystemConfigView::from_cfg(&cfg, "token".into())
}

/// config 端点全链：三态门 + 六组包络全键在场 + secrets 只出布尔
/// （值零外泄——引子 token 与 sk- key 均不出现在响应体）。
#[tokio::test]
async fn config_gate_envelope_and_redaction() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app_with_system(dir.path(), BOOTSTRAP, test_view());

    // ---- 三态门 ----
    assert_eq!(
        req(&app, "GET", "/api/system/config").await.status(),
        StatusCode::UNAUTHORIZED,
        "未鉴权应 401"
    );
    let user_tok = create_user_via_api(&app, BOOTSTRAP, "norbert", false).await;
    assert_eq!(
        bearer(&app, &user_tok, "/api/system/config").await.status(),
        StatusCode::FORBIDDEN,
        "非超管应 403"
    );
    assert_eq!(
        bearer(&app, &user_tok, "/api/system/backup").await.status(),
        StatusCode::FORBIDDEN,
        "非超管 backup 端点同门 403"
    );

    // ---- 超管 200：包络全键 ----
    let resp = bearer(&app, BOOTSTRAP, "/api/system/config").await;
    assert_eq!(resp.status(), StatusCode::OK, "超管应 200");
    let raw = body_string(resp).await;
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    for key in [
        "llm_chat",
        "llm_chat_small",
        "llm_embedding",
        "llm_reranker",
        "llm_vision",
        "metrics_enabled",
    ] {
        assert!(v["capability"][key].is_boolean(), "capability.{key} 在场");
    }
    assert_eq!(v["auth"]["mode"], serde_json::json!("token"));
    for key in [
        "llm_chat_api_key",
        "llm_embedding_api_key",
        "llm_reranker_api_key",
        "llm_vision_api_key",
        "ldap_service_password",
        "postgres_dsn",
        "neo4j_password",
        "oauth_signing_key",
        "auth_token",
    ] {
        assert!(v["auth"]["secrets"][key].is_boolean(), "secrets.{key} 在场");
    }
    assert!(v["runtime"]["rate_limit_per_min"].is_u64());
    assert!(v["runtime"]["transcript_retention_days"].is_u64());
    assert!(v["governance"]["require_approval"].is_array());
    assert!(v["governance"]["auto_approve_min_confidence"].is_null());
    assert!(v["backup"]["strategy"].is_string());
    assert!(v["backup"]["interval_secs"].is_u64());
    assert!(v["backup"]["keep"].is_u64());
    assert!(v["ingest"]["roots_agents"].is_u64());
    assert!(v["ingest"]["roots_total"].is_u64());
    // 引子配置的布尔位（from_cfg 映射正确性锚）
    assert_eq!(v["capability"]["llm_chat"], serde_json::json!(true));
    assert_eq!(
        v["auth"]["secrets"]["llm_chat_api_key"],
        serde_json::json!(true)
    );
    assert_eq!(v["auth"]["secrets"]["auth_token"], serde_json::json!(true));
    assert_eq!(
        v["auth"]["secrets"]["llm_embedding_api_key"],
        serde_json::json!(false)
    );

    // ---- 脱敏：引子值零外泄（token 明文与 sk- key 均不出现在体）----
    assert!(!raw.contains("sk-test-secret-123"), "api key 值不得外泄");
    assert!(!raw.contains(BOOTSTRAP), "auth_token 值不得外泄");
}

/// backup 端点：三态门 + 快照清单（正式名过滤、字典序倒序 =
/// 新→旧、latest_success = 最新 mtime、.tmp 不进清单、keep 回显）。
#[tokio::test]
async fn backup_gate_listing_order_and_tmp_exclusion() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // ---- 三态门（401 / 403 见 config 用例；此处补无凭据 401）----
    assert_eq!(
        req(&app, "GET", "/api/system/backup").await.status(),
        StatusCode::UNAUTHORIZED,
        "未鉴权应 401"
    );

    // ---- 手造快照（backup.rs prune 测试同款文件名形态）----
    let b = dir.path().join("backups");
    std::fs::create_dir_all(&b).unwrap();
    for n in [
        "lingtai-20260101T000000.db",
        "lingtai-20260102T000000.db",
        "lingtai-20260102T000000.db.tmp",
        "lingtai-20260103T000000.dump",
        "junk.db",
        "lingtai-notes.txt",
    ] {
        std::fs::write(b.join(n), b"snapshot-bytes").unwrap();
    }

    let resp = bearer(&app, BOOTSTRAP, "/api/system/backup").await;
    assert_eq!(resp.status(), StatusCode::OK, "超管应 200");
    let v = json_body(resp).await;
    let snaps = v["snapshots"].as_array().expect("snapshots 数组");
    assert_eq!(snaps.len(), 3, "正式名 3 行（.tmp/junk/notes 不计）：{v}");
    let names: Vec<&str> = snaps.iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "lingtai-20260103T000000.dump",
            "lingtai-20260102T000000.db",
            "lingtai-20260101T000000.db",
        ],
        "文件名字典序倒序 = 新→旧：{v}"
    );
    assert!(!raw_names_contains(&names, ".tmp"), ".tmp 不进清单");
    for s in snaps {
        assert!(s["size_bytes"].is_u64(), "size_bytes 在场");
        assert!(
            s["modified"].as_str().is_some_and(|m| !m.is_empty()),
            "modified RFC3339 在场"
        );
    }
    assert_eq!(v["keep"], serde_json::json!(24), "keep 回显缺省 24：{v}");
    let latest = v["latest_success"]
        .as_str()
        .expect("latest_success 非 null");
    assert_eq!(
        serde_json::json!(latest),
        snaps[0]["modified"],
        "latest_success = 最新快照 modified：{v}"
    );
}

fn raw_names_contains(names: &[&str], needle: &str) -> bool {
    names.iter().any(|n| n.contains(needle))
}

/// backup 目录缺席：snapshots 空数组 + latest_success null（观测面
/// 降级不 500——Lingtai::open 不建 backups 目录，缺席是合法态）。
#[tokio::test]
async fn backup_empty_when_dir_missing() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    assert!(!dir.path().join("backups").exists(), "前置：目录缺席");

    let resp = bearer(&app, BOOTSTRAP, "/api/system/backup").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["snapshots"], serde_json::json!([]), "空清单：{v}");
    assert_eq!(v["latest_success"], serde_json::Value::Null, "无最新：{v}");
    assert_eq!(v["keep"], serde_json::json!(24), "keep 恒在场：{v}");
}

/// 鉴权关闭（build_router 无 identities，serve.rs 同款 bare 形态）：
/// 信任态放行——无凭据两端点 200（config 出包络 / backup 出空清单）。
#[tokio::test]
async fn auth_off_trusted_mode_200() {
    let dir = DataDir::new();
    let lt = Arc::new(lingtai_memory::Lingtai::open(dir.path()).unwrap());
    let bare = lingtai_server::build_router(lingtai_server::AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: lingtai_mcp::MemServer {
            backend: Arc::new(lingtai_mcp::DirectBackend::with_defaults(Arc::clone(&lt))),
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    });
    let resp = req(&bare, "GET", "/api/system/config").await;
    assert_eq!(resp.status(), StatusCode::OK, "信任态 config 应 200");
    let v = json_body(resp).await;
    assert_eq!(
        v["auth"]["mode"],
        serde_json::json!("token"),
        "Default::default() 视图的 auth_mode 占位值（生产 run() 恒显式装填）：{v}"
    );
    let resp = req(&bare, "GET", "/api/system/backup").await;
    assert_eq!(resp.status(), StatusCode::OK, "信任态 backup 应 200");
    let v = json_body(resp).await;
    assert_eq!(v["snapshots"], serde_json::json!([]), "空清单：{v}");
}
