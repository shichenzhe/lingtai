//! DirectBackend 集成测试：真实 lingtai-core 往返（TDD Step 1，先于实现）。

use std::path::Path;
use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_core::model::{MemoryStatus, MemoryType};
use lingtai_mcp::{
    AddMemoryRequest, CaptureEvent, DirectBackend, MemoryBackend, MemoryDto, capture_event,
};

#[tokio::test]
async fn direct_backend_crud() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend {
        lt,
        default_scope: "personal:hjx".into(),
    };
    let m = b
        .add(AddMemoryRequest {
            type_: "procedural".into(),
            body: "发布前跑 lingtai export 校验".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
        })
        .await
        .unwrap();
    assert_eq!(m.status, "pending");
    let found = b.search("export 校验", None, None).await.unwrap();
    assert!(found.iter().any(|x| x.id == m.id));
    let got = b.get(&m.id).await.unwrap().unwrap();
    assert_eq!(got.body, "发布前跑 lingtai export 校验");
}

#[tokio::test]
async fn capture_transcript_vs_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    };

    // kind="transcript" + 合法 payload → transcripts 表 +1（直查底账库验证），events 表不变
    let (t0, e0) = (
        count(dir.path(), "transcripts"),
        count(dir.path(), "events"),
    );
    b.capture(CaptureEvent {
        kind: "transcript".into(),
        payload: serde_json::json!({
            "machine": "mac-1", "project": "lingtai", "session_id": "s-1",
            "agent": "claude", "content": "用户要求先写测试再实现"
        }),
    })
    .await
    .unwrap();
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);
    assert_eq!(count(dir.path(), "events"), e0);
    // 经 lt.store 验证：最近事件里没有 transcript 混入
    assert!(lt.store.list_recent_events(10).await.unwrap().is_empty());

    // kind="hook" → events 表 +1（actor=agent），transcripts 不变
    b.capture(CaptureEvent {
        kind: "hook".into(),
        payload: serde_json::json!({"tool": "mem_add"}),
    })
    .await
    .unwrap();
    let events = lt.store.list_recent_events(10).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1, "hook");
    assert_eq!(events[0].2, "agent");
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);

    // transcript payload 缺字段 → Err 且不落库
    let bad = b
        .capture(CaptureEvent {
            kind: "transcript".into(),
            payload: serde_json::json!({"machine": "mac-1"}),
        })
        .await;
    assert!(bad.is_err());
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);
}

#[test]
fn dto_serde_roundtrip() {
    // MemoryDto ↔ JSON 字段名：Rust 字段 type_ 的 wire 键统一为 `type`（serde rename）
    let dto = MemoryDto {
        id: "01jdz0m8ry4mq2xq5v2y8a9b1c".into(),
        type_: "semantic".into(),
        scope: "personal:hjx".into(),
        title: Some("构建约定".into()),
        body: "统一使用 pnpm 安装依赖".into(),
        confidence: 0.9,
        status: "pending".into(),
        tags: vec!["fe".into()],
        sources: vec!["chat:42".into()],
        modified_at: "2026-11-15T08:00:00Z".into(),
    };
    let v = serde_json::to_value(&dto).unwrap();
    assert_eq!(v["type"], "semantic");
    assert!(v.get("type_").is_none(), "wire 键不得残留 type_: {v}");
    assert_eq!(v["modified_at"], "2026-11-15T08:00:00Z");
    let back: MemoryDto = serde_json::from_value(v).unwrap();
    assert_eq!(back, dto);

    // AddMemoryRequest：wire 键 `type`；可选字段缺省（title/scope/tags/sources 均有 default）
    let req: AddMemoryRequest = serde_json::from_value(serde_json::json!({
        "type": "episodic", "body": "正文内容"
    }))
    .unwrap();
    assert_eq!(req.type_, "episodic");
    assert_eq!(req.title, None);
    assert_eq!(req.scope, None);
    assert_eq!(req.tags, Vec::<String>::new());
    assert_eq!(req.sources, Vec::<String>::new());

    // CaptureEvent：payload 缺省为 Null
    let ev: CaptureEvent = serde_json::from_value(serde_json::json!({"kind": "hook"})).unwrap();
    assert_eq!(ev.kind, "hook");
    assert!(ev.payload.is_null());
}

/// 只读直查底账库行数（transcripts/events），补 store 缺少的列表 API 供断言“表 +1”。
fn count(data_dir: &Path, table: &str) -> i64 {
    let conn = rusqlite::Connection::open_with_flags(
        data_dir.join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

// ---- M2-9：mem_save 后嵌入 + mem_search 切 hybrid（与 REST 同一行为） ----

use lingtai_core::index::MemFilter;
use lingtai_core::llm::EmbedCfg;
use lingtai_core::model::{MemoryStatus as St, MemoryType as Ty, NewMemory};
use lingtai_core::vector::Embedder;
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn embedder_for(base: &str) -> Embedder {
    Embedder::new(&EmbedCfg {
        base_url: base.to_string(),
        model: "test-embed-model".to_string(),
        api_key: None,
        dims: None,
    })
    .unwrap()
}

#[tokio::test]
async fn direct_add_embeds_after_add() {
    let dir = tempfile::tempdir().unwrap();
    // dims=2：嵌入 mock 为 2 维（R-M3-6：vec0 表维度 open 时固定）
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["新增正文：统一使用 pnpm 管理依赖"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.3, 0.4]}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let b = DirectBackend {
        lt,
        default_scope: "personal:hjx".into(),
    };
    let dto = b
        .add(AddMemoryRequest {
            type_: "episodic".into(),
            body: "新增正文：统一使用 pnpm 管理依赖".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
        })
        .await
        .unwrap();
    assert_eq!(dto.status, "pending");
    let vecs = b.lt.store.get_all_vectors().await.unwrap();
    assert_eq!(vecs.len(), 1, "mem_save 后应内联完成嵌入");
    assert_eq!(vecs[0].0, dto.id);
    server.verify().await;
}

#[tokio::test]
async fn direct_search_uses_hybrid_vector_recall() {
    // 语义近邻场景（与 core/REST 同款）：查询与 A 零 BM25 重叠，
    // mem_search 切 hybrid 后应经向量路召回 A
    let dir = tempfile::tempdir().unwrap();
    // dims=2：种子向量与查询嵌入 mock 均为 2 维（R-M3-6）
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let a = lt
        .add(NewMemory {
            type_: Ty::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "数据库连接池要用 pgbouncer".into(),
            confidence: 0.9,
            status: St::Active,
            tags: vec![],
            sources: vec![],
        })
        .await
        .unwrap();
    lt.add(NewMemory {
        type_: Ty::Semantic,
        scope: "personal:hjx".into(),
        title: None,
        body: "前端构建用 vite 构建".into(),
        confidence: 0.9,
        status: St::Active,
        tags: vec![],
        sources: vec![],
    })
    .await
    .unwrap();
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    // B 向量与查询嵌入近正交
    {
        let mems = lt
            .store
            .list_memories(None, None, None, 10, 0)
            .await
            .unwrap();
        let b = mems.iter().find(|m| m.id != a.id).unwrap();
        lt.store
            .upsert_vector(&b.id, 2, &[0.1, 0.99])
            .await
            .unwrap();
    }

    // 前置：同步 search（纯 BM25）确实不命中 A
    assert!(
        lt.search("连接经常耗尽", &MemFilter::default(), 10)
            .unwrap()
            .is_empty()
    );

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(body_json(serde_json::json!({
            "model": "test-embed-model",
            "input": ["连接经常耗尽"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"index": 0, "embedding": [0.95, 0.15]}]
        })))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));

    let b = DirectBackend {
        lt,
        default_scope: "personal:hjx".into(),
    };
    let found = b.search("连接经常耗尽", None, None).await.unwrap();
    assert!(
        found.iter().any(|x| x.id == a.id),
        "mem_search 走 hybrid：与 REST 一致经向量路召回 A"
    );
}

// ---- M14（spec §12.10-2，Task B）：Rewrite 重捕获的软失效联动（direct 面）----

fn transcript_event(machine: &str, session_id: &str, content: &str) -> CaptureEvent {
    CaptureEvent {
        kind: "transcript".into(),
        payload: serde_json::json!({
            "machine": machine, "project": "lingtai",
            "session_id": session_id, "agent": "claude-code", "content": content
        }),
    }
}

/// 一条 active episodic，sources 指向给定会话的新格式内容寻址指针。
async fn session_memory(
    lt: &Lingtai,
    machine: &str,
    session_id: &str,
) -> lingtai_core::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("旧分支记忆".into()),
        body: "回退前的会话决策记忆。".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:t:{machine}:{session_id}:{}", "ab".repeat(8))],
    })
    .await
    .unwrap()
}

/// Rewrite 重捕获（非前缀）→ 旧 source 记忆软失效（conflict + 审计事件）；
/// 首次归档与 Growth/Unchanged 不联动（spec：增长交给 merge，同内容 NOOP）。
#[tokio::test]
async fn capture_rewrite_soft_invalidates_session_memories() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    };
    let m = session_memory(&lt, "mac-9", "s-9").await;

    // 首次归档（无旧行）：不联动
    b.capture(transcript_event("mac-9", "s-9", "分支甲的会话流水"))
        .await
        .unwrap();
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "首次归档无替换，不联动"
    );

    // Growth（旧内容是新内容的前缀）：如实判定但不联动
    b.capture(transcript_event("mac-9", "s-9", "分支甲的会话流水+续写"))
        .await
        .unwrap();
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "Growth 不联动（增长语义交给 merge 兜底）"
    );

    // Unchanged（逐字节相同）：全链路 NOOP
    b.capture(transcript_event("mac-9", "s-9", "分支甲的会话流水+续写"))
        .await
        .unwrap();
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );

    // Rewrite（回退/分叉）：软失效联动
    b.capture(transcript_event("mac-9", "s-9", "回退后的另一分支流水"))
        .await
        .unwrap();
    let got = lt.store.get_memory(&m.id).await.unwrap().unwrap();
    assert_eq!(
        got.status,
        MemoryStatus::Conflict,
        "Rewrite 重捕获后旧 source 记忆置 conflict（不删除）"
    );
    assert_eq!(got.body, m.body, "正文不动（仅状态位）");
    // 审计事件一条（actor=capture；payload 列失效 memory_id）
    let events = lt.store.list_recent_events(10).await.unwrap();
    assert!(
        events
            .iter()
            .any(|(_, kind, actor, _)| kind == "memories.invalidated" && actor == "capture"),
        "联动落 memories.invalidated 事件（actor=capture）"
    );
    let payloads = lt
        .store
        .latest_event_payloads(&["memories.invalidated".to_string()])
        .await
        .unwrap();
    let payload = payloads
        .iter()
        .find(|(kind, _)| kind == "memories.invalidated")
        .and_then(|(_, p)| p.as_ref())
        .expect("联动事件 payload 在位");
    assert!(
        payload
            .get("memory_ids")
            .unwrap()
            .to_string()
            .contains(&m.id),
        "事件 payload 列出失效 memory_id：{payload}"
    );
}

/// `[dream] invalidate_on_rewrite = false`（经门面注入）：Rewrite 只判定
/// 不联动——开关语义对 MCP direct 面同样生效。
#[tokio::test]
async fn capture_rewrite_respects_invalidate_on_rewrite_switch() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.set_invalidate_on_rewrite(false);
    let b = DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    };
    let m = session_memory(&lt, "mac-9", "s-off").await;

    b.capture(transcript_event("mac-9", "s-off", "分支甲流水"))
        .await
        .unwrap();
    b.capture(transcript_event("mac-9", "s-off", "另一分支流水"))
        .await
        .unwrap();
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "开关关：Rewrite 只判定不联动"
    );
    assert!(
        !lt.store
            .list_recent_events(10)
            .await
            .unwrap()
            .iter()
            .any(|(_, kind, _, _)| kind == "memories.invalidated"),
        "开关关：不落联动事件"
    );
}

// ---- M18（spec §12.14，Task 2）：owner 身份注入（显式参数，与 actor 正交） ----

/// `capture_event` 的 owner 是显式入参（不反解 actor 字符串——REST 面传
/// token 解析出的用户名，与 `human:<user>` 审计串正交）；MCP direct 面
/// （mem_capture）无身份传播，恒 `"default"`；payload 携带的外来 owner
/// 字段被服务端忽略（R-M18-1）。
#[tokio::test]
async fn capture_event_owner_parameter_scopes_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());

    // REST 面等价直调：owner=alice 落库（与 actor 审计串各自独立）
    capture_event(
        &lt,
        transcript_event("mac-m18", "s-a", "alice 的会话流水"),
        "human:alice",
        "alice",
    )
    .await
    .unwrap();
    let got = lt
        .store
        .latest_transcript_for("alice", "mac-m18", "s-a")
        .await
        .unwrap()
        .expect("owner=alice 行在场");
    assert_eq!(got.content, "alice 的会话流水");

    // MCP direct 面：无身份传播 → owner 恒 default；payload 外来 owner
    // 字段不得成为租户（R-M18-1——TranscriptPayload 无该字段）
    let b = DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:default".into(),
    };
    let mut ev = transcript_event("mac-m18", "s-a", "bob 侧的会话流水");
    ev.payload
        .as_object_mut()
        .unwrap()
        .insert("owner".into(), serde_json::json!("mallory"));
    b.capture(ev).await.unwrap();
    assert!(
        lt.store
            .latest_transcript_for("mallory", "mac-m18", "s-a")
            .await
            .unwrap()
            .is_none(),
        "payload 外来 owner 不得成为租户（R-M18-1）"
    );
    assert!(
        lt.store
            .latest_transcript_for("default", "mac-m18", "s-a")
            .await
            .unwrap()
            .is_some(),
        "MCP direct 面无身份传播，owner 恒 default"
    );
    // 与 alice 行共存（owner 范围 upsert 键，T1 语义在 capture 面生效）
    assert!(
        lt.store
            .latest_transcript_for("alice", "mac-m18", "s-a")
            .await
            .unwrap()
            .is_some()
    );
}
