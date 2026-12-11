//! 事件 kind 目录端点集成测试（oneshot 驱动真实 router）。
//!
//! `GET /api/events/kinds` 是审计页「类型」标题与 Webhook 订阅选项的
//! 单一数据源。本文件锁定：目录项字段齐全（kind / domain / 中英标题）、
//! kind 唯一、域表覆盖每个目录项、审计浏览白名单 ⊆ 目录、静态目录非
//! 超管可读（无敏感数据）。

mod common;

use common::{DataDir, authed_test_app, create_user};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-event-kinds-bootstrap";

async fn bearer(app: &axum::Router, token: &str, uri: &str) -> serde_json::Value {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "GET {uri}");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn event_kinds_catalog_is_complete_grouped_and_bilingual() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let v = bearer(&app, BOOTSTRAP, "/api/events/kinds").await;

    let kinds = v["kinds"].as_array().expect("kinds 数组");
    let domains = v["domains"].as_array().expect("domains 数组");
    assert!(!kinds.is_empty() && !domains.is_empty(), "{v}");

    // 每项字段齐全非空；中文标题不等于裸 kind（否则等于没翻译）；
    // 域 id 在域表里
    let domain_ids: Vec<&str> = domains.iter().map(|d| d["id"].as_str().unwrap()).collect();
    for d in domains {
        assert!(!d["zh"].as_str().unwrap().is_empty() && !d["en"].as_str().unwrap().is_empty());
    }
    for k in kinds {
        let kind = k["kind"].as_str().expect("kind 字串");
        for f in ["zh", "en", "domain"] {
            assert!(!k[f].as_str().unwrap().is_empty(), "{kind} 缺 {f}：{k}");
        }
        assert_ne!(k["zh"], kind, "{kind} 缺中文标题");
        assert!(
            domain_ids.contains(&k["domain"].as_str().unwrap()),
            "{kind} 域不在域表"
        );
        assert_eq!(
            kind.split('.').next(),
            Some(k["domain"].as_str().unwrap()),
            "{kind} 的域应等于线值首段"
        );
    }

    // kind 唯一
    let mut names: Vec<&str> = kinds.iter().map(|k| k["kind"].as_str().unwrap()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), kinds.len(), "目录 kind 唯一");

    // 审计浏览白名单 ⊆ 目录（审计页每个类型都有标题）
    let audit = bearer(&app, BOOTSTRAP, "/api/audit").await;
    let whitelist: Vec<&str> = audit["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    let missing: Vec<&&str> = whitelist.iter().filter(|k| !names.contains(k)).collect();
    assert!(missing.is_empty(), "审计白名单 kind 不在目录：{missing:?}");

    // 代表项：实体面新事件 + Webhook 可订阅的采集事件在目录里
    for k in [
        "team.created",
        "project.team.set",
        "ingest.scan",
        "webhook.created",
    ] {
        assert!(names.contains(&k), "{k} 应在目录");
    }

    // 静态目录无敏感数据：非超管可读（订阅 / 审计页本身的门在各自端点）
    let tok = create_user(&app, BOOTSTRAP, "oliver").await;
    let v2 = bearer(&app, &tok, "/api/events/kinds").await;
    assert_eq!(v2, v, "非超管读到同一目录");
}
