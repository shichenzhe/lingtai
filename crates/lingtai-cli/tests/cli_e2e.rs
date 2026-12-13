//! CLI e2e（TDD Step 1）：bind 127.0.0.1:0 起真实 serve（build_router + axum::serve
//! 自组，run() 不支持随机端口回报），然后走 CLI 的 client 逻辑函数
//! （`RestBackend`——save/search/get/index 抽出的可测 HTTP 层）断言 save→search 命中。

use std::sync::Arc;

use lingtai_mcp::{DirectBackend, MemServer, MemoryAddRequest, MemoryBackend, RestBackend};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_types::model::{HandoffStatus, NewHandoff};

#[track_caller]
fn test_state(dir: &std::path::Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    // 对齐 run() 无鉴权装配（R-B15-2：缺省 auto-approve——save 即 active
    // 可检索，save→search 命中语义与生产一致）
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:default",
        "default",
        Some(lingtai_memory::AutoReviewPolicy {
            min_confidence: 0.5,
            conflict_floor: None,
        }),
    ));
    AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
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

#[tokio::test]
async fn save_then_search_hits_via_real_serve() {
    let dir = tempfile::tempdir().unwrap();
    let app = build_router(test_state(dir.path()));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = RestBackend {
        base: reqwest::Url::parse(&format!("http://{addr}")).unwrap(),
        auth_token: None,
        timeout: None,
    };

    // save：POST /api/memories → 201 Dto（scope 缺省回填、status=pending）
    // 请求体 wire 键统一 `type`（M2 起，不再序列化为 `type_`）
    let request = MemoryAddRequest {
        type_: "episodic".into(),
        body: "灵台 M1 端到端冒烟正文".into(),
        title: Some("端到端".into()),
        scope: None,
        tags: vec!["e2e".into()],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        confidence: None,
        occurred_at: None,
    };
    let req_v = serde_json::to_value(&request).unwrap();
    assert_eq!(req_v["type"], "episodic");
    assert!(
        req_v.get("type_").is_none(),
        "save 请求体不得残留 type_: {req_v}"
    );
    let dto = client.add(request).await.unwrap();
    // R-B15-2：无鉴权装配缺省自动批（自报缺省 0.5 ≥ 0.5）→ active
    assert_eq!(dto.status, "active");
    assert_eq!(dto.scope, "personal:default");

    // search：GET /api/search?q=...&limit=... → 命中刚 save 的那条
    let hits = client
        .search_with_limit("端到端 冒烟", None, None, 20)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == dto.id),
        "save 后 search 应命中 {}: {hits:?}",
        dto.id
    );

    // get 与 index 走同一后端
    let got = client.get(&dto.id).await.unwrap().expect("get 应命中");
    assert_eq!(got.body, "灵台 M1 端到端冒烟正文");
    let view = client
        .index_view(Some("personal:default"), 200)
        .await
        .unwrap();
    assert!(view.contains(&dto.id), "index 视图应含新记忆: {view}");
}

/// 交接单三件工具对真 serve 的往返（lingtai-mcp 不得依赖 lingtai-server，
/// 故放本 crate）：无鉴权信任态 serve 的「我」是 default；重复 accept 走
/// 真 409——中继层回查详情折成幂等成功（wiremock 之外的真链路口径）。
#[tokio::test]
async fn handoff_tools_roundtrip_via_real_serve() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = Arc::clone(&st.lt);
    let seeded = lt
        .store
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: Some("mac-a".into()),
            from_agent: Some("claude-code".into()),
            to_user: "default".into(),
            to_machine: Some("mac-b".into()),
            to_agent: None,
            note: serde_json::json!({
                "state": ["现状一。", "现状二。"], "decisions": "决策。",
                "next_steps": "下一步。", "pitfalls": "坑。"
            }),
            docs: serde_json::json!([{ "name": "runbook.md", "content": "正文。" }]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .await
        .unwrap();

    let app = build_router(st);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client = RestBackend {
        base: reqwest::Url::parse(&format!("http://{addr}")).unwrap(),
        auth_token: None,
        timeout: None,
    };

    // list：恰一张播下的 pending 单；note.state 保持数组形态原样搬运
    let inbox = client.handoff_list("in", None, false).await.unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].base.id, seeded.id);
    assert_eq!((inbox[0].docs_count, inbox[0].memory_count), (1, 0));
    assert_eq!(inbox[0].base.status, "pending");
    assert!(
        inbox[0].base.note["state"].is_array(),
        "workbench 形态原样搬运（数组不改写）"
    );

    // get：docs 全文对得上；declined 是 REST 回查键，不进 MCP 面
    let detail = client
        .handoff_get(&seeded.id, None, false)
        .await
        .unwrap()
        .expect("详情应命中");
    assert_eq!(detail.docs[0]["name"], "runbook.md");
    assert_eq!(detail.docs[0]["content"], "正文。");
    assert!(detail.memory_snapshots.is_array());
    let dv = serde_json::to_value(&detail).unwrap();
    assert!(dv.get("declined").is_none(), "declined 不进 MCP 面：{dv}");

    // 404：真 serve 的无行 → None
    assert!(
        client
            .handoff_get("no-such-id", None, false)
            .await
            .unwrap()
            .is_none()
    );

    // accept：首次真转移；重复 accept = 真 409 → 回查折成幂等成功
    let out = client
        .handoff_accept(&seeded.id, None, false)
        .await
        .unwrap();
    assert_eq!((out.status.as_str(), out.already), ("accepted", false));
    let again = client
        .handoff_accept(&seeded.id, None, false)
        .await
        .unwrap();
    assert_eq!((again.status.as_str(), again.already), ("accepted", true));

    // 底账：状态翻 accepted；重复 accept 不落第二条事件
    assert_eq!(
        lt.store
            .get_handoff(&seeded.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        HandoffStatus::Accepted
    );
    let events = lt
        .store
        .list_events_by_kind("handoff.accepted", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);

    // accepted 属活跃态——list 仍列出这张单
    assert_eq!(
        client.handoff_list("in", None, false).await.unwrap().len(),
        1
    );
}
