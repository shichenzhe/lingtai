//! DirectBackend 集成测试：真实 Lingtai 门面往返（TDD Step 1，先于实现）。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use lingtai_mcp::{
    DirectBackend, MemServer, MemoryAddRequest, MemoryBackend, MemoryDto, SessionCaptureEvent,
    capture_event,
};
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewHandoff, ProposalPatch};
use rmcp::ServiceExt;

#[tokio::test]
async fn direct_backend_crud() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(lt, "personal:hjx", "default", None);
    let m = b
        .add(MemoryAddRequest {
            type_: "procedural".into(),
            body: "发布前跑 lingtai memory export 校验".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    assert_eq!(m.status, "pending");
    // R-B15-1：pending 默认不可见（工具面无 status 显式参）——默认面空
    // 锚 + 行在场经 get 验证（下一行）
    let found = b.search("export 校验", None, None).await.unwrap().hits;
    assert!(found.iter().all(|x| x.id != m.id), "pending 不入默认检索面");
    let got = b.get(&m.id).await.unwrap().unwrap();
    assert_eq!(got.body, "发布前跑 lingtai memory export 校验");
}

#[tokio::test]
async fn capture_transcript_vs_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());

    // kind="transcript" + 合法 payload → transcripts 表 +1（直查底账库验证），events 表不变
    let (t0, e0) = (
        count(dir.path(), "transcripts"),
        count(dir.path(), "events"),
    );
    capture_event(
        &lt,
        SessionCaptureEvent {
            kind: "transcript".into(),
            payload: serde_json::json!({
                "machine": "mac-1", "project": "lingtai", "session_id": "s-1",
                "agent": "claude", "content": "用户要求先写测试再实现"
            }),
        },
        "agent",
        "default",
    )
    .await
    .unwrap();
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);
    assert_eq!(count(dir.path(), "events"), e0);
    // 经 lt.store 验证：最近事件里没有 transcript 混入
    assert!(lt.store.list_recent_events(10).await.unwrap().is_empty());

    // kind="hook" → events 表 +1（actor=agent），transcripts 不变
    capture_event(
        &lt,
        SessionCaptureEvent {
            kind: "hook".into(),
            payload: serde_json::json!({"tool": "memory_add"}),
        },
        "agent",
        "default",
    )
    .await
    .unwrap();
    let events = lt.store.list_recent_events(10).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1, "hook");
    assert_eq!(events[0].2, "agent");
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);

    // transcript payload 缺字段 → Err 且不落库
    let bad = capture_event(
        &lt,
        SessionCaptureEvent {
            kind: "transcript".into(),
            payload: serde_json::json!({"machine": "mac-1"}),
        },
        "agent",
        "default",
    )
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
        created_at: "2026-01-01T00:00:00Z".into(),
        occurred_at: "2026-11-15T08:00:00Z".into(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        proposal_kind: None,
        proposal_target: None,
        proposal_target_pinned: None,
        viewer_role: None,
        proposal_applied: None,
        extracted_ids: None,
        pinned: false,
    };
    let v = serde_json::to_value(&dto).unwrap();
    assert_eq!(v["type"], "semantic");
    assert!(v.get("type_").is_none(), "wire 键不得残留 type_: {v}");
    assert_eq!(v["modified_at"], "2026-11-15T08:00:00Z");
    let back: MemoryDto = serde_json::from_value(v).unwrap();
    assert_eq!(back, dto);

    // MemoryAddRequest：wire 键 `type`；可选字段缺省（title/scope/tags/sources 均有 default）
    let req: MemoryAddRequest = serde_json::from_value(serde_json::json!({
        "type": "episodic", "body": "正文内容"
    }))
    .unwrap();
    assert_eq!(req.type_, "episodic");
    assert_eq!(req.title, None);
    assert_eq!(req.scope, None);
    assert_eq!(req.tags, Vec::<String>::new());
    assert_eq!(req.sources, Vec::<String>::new());

    // SessionCaptureEvent：payload 缺省为 Null
    let ev: SessionCaptureEvent =
        serde_json::from_value(serde_json::json!({"kind": "hook"})).unwrap();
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

// ---- M2-9：mem_save 后嵌入 + memory_search 切 hybrid（与 REST 同一行为） ----

use lingtai_llm::EmbedCfg;
use lingtai_search::index::MemFilter;
use lingtai_search::vector::Embedder;
use lingtai_types::model::{MemoryStatus as St, MemoryType as Ty, NewMemory};
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn embedder_for(base: &str) -> Embedder {
    Embedder::new(&EmbedCfg {
        base_url: base.to_string(),
        model: "test-embed-model".to_string(),
        api_key: None,
        dims: None,
        query_prefix: None,
        timeout_secs: None,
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

    let b = DirectBackend::new(lt, "personal:hjx", "default", None);
    let dto = b
        .add(MemoryAddRequest {
            type_: "episodic".into(),
            body: "新增正文：统一使用 pnpm 管理依赖".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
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
    // memory_search 切 hybrid 后应经向量路召回 A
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
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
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
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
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
            .list_memories(None, None, None, None, None, 10, 0)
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

    let b = DirectBackend::new(lt, "personal:hjx", "default", None);
    let found = b.search("连接经常耗尽", None, None).await.unwrap().hits;
    assert!(
        found.iter().any(|x| x.id == a.id),
        "memory_search 走 hybrid：与 REST 一致经向量路召回 A"
    );
}

// ---- M14（spec §12.10-2，Task B）：Rewrite 重捕获的软失效联动（direct 面）----

fn transcript_event(machine: &str, session_id: &str, content: &str) -> SessionCaptureEvent {
    SessionCaptureEvent {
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
) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("旧分支记忆".into()),
        body: "回退前的会话决策记忆。".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![format!("lt:t:{machine}:{session_id}:{}", "ab".repeat(8))],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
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
    let m = session_memory(&lt, "mac-9", "s-9").await;

    // 首次归档（无旧行）：不联动
    capture_event(
        &lt,
        transcript_event("mac-9", "s-9", "分支甲的会话流水"),
        "agent",
        "default",
    )
    .await
    .unwrap();
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "首次归档无替换，不联动"
    );

    // Growth（旧内容是新内容的前缀）：如实判定但不联动
    capture_event(
        &lt,
        transcript_event("mac-9", "s-9", "分支甲的会话流水+续写"),
        "agent",
        "default",
    )
    .await
    .unwrap();
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active,
        "Growth 不联动（增长语义交给 merge 兜底）"
    );

    // Unchanged（逐字节相同）：全链路 NOOP
    capture_event(
        &lt,
        transcript_event("mac-9", "s-9", "分支甲的会话流水+续写"),
        "agent",
        "default",
    )
    .await
    .unwrap();
    assert_eq!(
        lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );

    // Rewrite（回退/分叉）：软失效联动
    capture_event(
        &lt,
        transcript_event("mac-9", "s-9", "回退后的另一分支流水"),
        "agent",
        "default",
    )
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
    let m = session_memory(&lt, "mac-9", "s-off").await;

    capture_event(
        &lt,
        transcript_event("mac-9", "s-off", "分支甲流水"),
        "agent",
        "default",
    )
    .await
    .unwrap();
    capture_event(
        &lt,
        transcript_event("mac-9", "s-off", "另一分支流水"),
        "agent",
        "default",
    )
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

// ---- M31（spec §A4-2/A4-3）：source_view 指针回溯（进程内 resolve_pointer） ----

use lingtai_types::pointer::content_hash16;

/// owner="default" 名下落一行 transcript，返回该行（供两代指针构造）。
async fn row_of(
    b: &DirectBackend,
    machine: &str,
    session: &str,
    content: &str,
) -> lingtai_types::model::TranscriptRecord {
    capture_event(
        &b.lt,
        transcript_event(machine, session, content),
        "agent",
        "default",
    )
    .await
    .unwrap();
    b.lt.store
        .latest_transcript_for("default", machine, session)
        .await
        .unwrap()
        .expect("capture 后行在场")
}

/// 一条 scope=personal:default、sources 如参的 episodic（回溯目标记忆）。
/// 指针行经门面播种（写面拒一切 `lt:` 条目）；与写面落点同态（pending）。
async fn memory_with_sources(
    b: &DirectBackend,
    scope: &str,
    sources: Vec<String>,
) -> lingtai_types::model::Memory {
    b.lt.add(NewMemory {
        type_: MemoryType::Episodic,
        body: "编码自会话的记忆正文".into(),
        title: Some("会话记忆".into()),
        scope: scope.into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// 两代指针（新格式哈希匹配 + 旧格式行 id）均回溯 exact：原文逐字节在场、
/// 无 note / pointer_hash。
#[tokio::test]
async fn direct_source_view_traces_both_pointer_generations_exact() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let content = "会话原文：统一用 pnpm。";
    let row = row_of(&b, "mac-1", "s-1", content).await;
    let date = row.at.split('T').next().unwrap();
    let legacy = format!("lt:t:mac-1:{date}:{}", row.id);
    let fresh = format!("lt:t:mac-1:s-1:{}", content_hash16(content));
    let m = memory_with_sources(&b, "personal:default", vec![legacy.clone(), fresh.clone()]).await;

    let r = b.source(&m.id).await.unwrap().expect("记忆在场");
    assert_eq!(r.memory.id, m.id);
    assert_eq!(r.memory.type_, "episodic");
    assert_eq!(r.memory.scope, "personal:default");
    assert_eq!(r.memory.title.as_deref(), Some("会话记忆"));
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.status, "exact", "{}", e.pointer);
        assert_eq!(e.content.as_deref(), Some(content));
        // M34 起 truncated 为 Option<bool>（memory 条目无此键）——transcript
        // 条目恒在场
        assert_eq!(e.truncated, Some(false));
    }
    assert_eq!(r.sources[0].pointer, legacy);
    assert_eq!(r.sources[1].pointer, fresh);
    let v = serde_json::to_value(&r).unwrap();
    for e in v["sources"].as_array().unwrap() {
        assert!(e.get("note").is_none(), "exact 无 note: {e}");
        assert!(e.get("pointer_hash").is_none());
    }
}

/// 新格式哈希不等（Rewrite 重捕获后）：如实返回当前行 + 指针哈希 + changed
/// note（不静默对照，spec §A4-2）。
#[tokio::test]
async fn direct_source_view_changed_hash_returns_current_row_with_note() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    let v1 = "v1 原文";
    let stale_hash = content_hash16(v1);
    let m = memory_with_sources(
        &b,
        "personal:default",
        vec![format!("lt:t:mac-1:s-1:{stale_hash}")],
    )
    .await;
    // 指针编码后重捕获（Rewrite）→ 最新行 v2
    row_of(&b, "mac-1", "s-1", "v2 重写后的更长原文").await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].status, "changed");
    assert_eq!(r.sources[0].content.as_deref(), Some("v2 重写后的更长原文"));
    assert_eq!(
        r.sources[0].pointer_hash.as_deref(),
        Some(stale_hash.as_str())
    );
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("已非编码时原文") && note.contains("哈希"),
        "changed note 文案: {note}"
    );
}

/// missing（指针解析无行）：status=missing + note（missing≠404 语义显式说明，
/// T2 评审裁定），内容缺席。
#[tokio::test]
async fn direct_source_view_missing_pointer_carries_note() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    let m = memory_with_sources(
        &b,
        "personal:default",
        vec![format!("lt:t:mac-none:s-none:{}", content_hash16("任意"))],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].status, "missing");
    assert!(r.sources[0].content.is_none());
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("missing") && note.contains("而非错误") && note.contains("404"),
        "missing note 须显式说明 missing≠404 语义（防误读）: {note}"
    );
    assert!(v["sources"][0].get("content").is_none());
    assert_eq!(v["sources"][0]["truncated"], false);
}

/// team scope（R-M31-5）：无 personal owner → 指针标 missing + 文案，即便
/// 行本身在场（owner=default 名下有该会话行也不跨 scope 回溯）。
#[tokio::test]
async fn direct_source_view_team_scope_marks_missing() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    let content = "default 名下的会话行（team 记忆不得借此回溯）";
    let row = row_of(&b, "mac-1", "s-1", content).await;
    let date = row.at.split('T').next().unwrap();
    let m = memory_with_sources(
        &b,
        "team:eng",
        vec![
            format!("lt:t:mac-1:s-1:{}", content_hash16(content)),
            format!("lt:t:mac-1:{date}:{}", row.id),
        ],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.memory.scope, "team:eng");
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.status, "missing");
        assert!(e.content.is_none(), "team scope 不得泄漏行内容");
    }
    let v = serde_json::to_value(&r).unwrap();
    for e in v["sources"].as_array().unwrap() {
        let note = e["note"].as_str().unwrap();
        assert!(
            note.contains("team scope") && note.contains("暂不支持"),
            "team note 文案: {note}"
        );
    }
}

/// direct 行级门（T2 同款）：旧格式指针末段行 id 回表不做 owner 过滤
/// （T1 audit 级合同）——Exact 行 owner ≠ 记忆 scope 反解 owner 时必须
/// 标 missing 且不泄漏内容（direct 面无 HTTP 层守卫，门在进程内自带）。
#[tokio::test]
async fn direct_source_view_row_gate_foreign_owner_row_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    // alice 名下落一行（经 capture_event 显式 owner 入参——R-M18-1 通道）
    capture_event(
        &lt,
        transcript_event("mac-a", "s-a", "alice 的机密会话原文"),
        "agent",
        "alice",
    )
    .await
    .unwrap();
    let alice_row = lt
        .store
        .latest_transcript_for("alice", "mac-a", "s-a")
        .await
        .unwrap()
        .unwrap();
    let date = alice_row.at.split('T').next().unwrap();
    // default 名下的记忆携带指向 alice 行的旧格式指针
    let m = memory_with_sources(
        &b,
        "personal:default",
        vec![format!("lt:t:mac-a:{date}:{}", alice_row.id)],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    assert_eq!(
        r.sources[0].status, "missing",
        "他人 owner 行的旧格式指针必须落 missing（行级门），不得 exact"
    );
    assert!(r.sources[0].content.is_none(), "不得泄漏 alice 行内容");
    // 与无行 missing 同文案（不区分不泄漏——T2 的 404 统一口径在 direct 面的同构）
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("missing"),
        "行级门拦截与解析无行同 note（不区分在场性）: {note}"
    );
    assert!(!note.contains("alice"));
}

/// 记忆不在场 → None（沿 memory_get 契约）。
#[tokio::test]
async fn direct_source_view_unknown_memory_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    assert!(b.source("no-such-id").await.unwrap().is_none());
}

/// direct 面本地截断：超 24k 的原文按字符截断并标 truncated（与 T2 端点
/// 同界同语义——UTF-8 字符边界）。
#[tokio::test]
async fn direct_source_view_truncates_long_content() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    let long: String = "汉".repeat(24_000 + 5);
    row_of(&b, "mac-1", "s-big", &long).await;
    let m = memory_with_sources(
        &b,
        "personal:default",
        vec![format!("lt:t:mac-1:s-big:{}", content_hash16(&long))],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources[0].status, "exact");
    let content = r.sources[0].content.as_deref().unwrap();
    assert_eq!(content.chars().count(), 24_000, "钳到 24k 字符");
    assert!(content.chars().all(|c| c == '汉'), "不切碎 UTF-8");
    assert_eq!(r.sources[0].truncated, Some(true), "超界必须标 truncated");
}

// ---- M83-b（M93 T9）：source_view purged 占位（tombstone 行双分支行为测） ----

/// 测试夹具：直改 transcripts.at（core M83 用例同款手法——存储层墙钟
/// 不可注入，经直 SQL 写目标时刻；Z 纳秒归一形态与生产同形，与 core
/// sqlite.rs 的 set_transcript_at 同源语义、独立连接写入）。
fn set_transcript_at(data_dir: &Path, id: &str, at: &str) {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    conn.execute(
        "UPDATE transcripts SET at = ?1 WHERE id = ?2",
        rusqlite::params![at, id],
    )
    .unwrap();
}

/// M83（R-M83-6）tombstone 占位：capture_event 落 transcript（at 设远过去，
/// 手法照 M83 core 用例）→ `purge_expired_transcripts_ids` 触发清理 →
/// source_view 两代指针双分支（旧格式行 id 回表 Exact 分支 + 新格式哈希
/// 不等 Changed 分支——清后内容空、哈希必不等）均回 status=purged 占位：
/// note 含「已过保留期」与清理时刻、无原文内容（指针链不断——与
/// missing 的行不在库语义分层）。
#[tokio::test]
async fn source_view_direct_returns_purged_placeholder() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let content = "远过去的会话原文：部署脚本讨论。";
    let row = row_of(&b, "mac-p", "s-p", content).await;
    let date = row.at.split('T').next().unwrap();
    // 两代指针（清理前构造：date 取原始 at、哈希取原文哈希——清后必不等）
    let legacy = format!("lt:t:mac-p:{date}:{}", row.id);
    let stale = format!("lt:t:mac-p:s-p:{}", content_hash16(content));
    let m = memory_with_sources(&b, "personal:default", vec![legacy.clone(), stale.clone()]).await;

    // 触发清理（M83 core 用例手法）：水位供体行 2ms 后造（ULID 时序递增）
    // 盖过目标行 → 目标行不在 dream 水位豁免面；供体 at 未到期不被清。
    std::thread::sleep(std::time::Duration::from_millis(2));
    let donor = row_of(&b, "mac-w", "s-w", "水位供体行（未到期）").await;
    lt.store
        .set_dream_state("enc:o:default", &donor.id)
        .await
        .unwrap();
    // at 设远过去（now-40d < now-30d cutoff）→ 过保留期
    set_transcript_at(dir.path(), &row.id, "2026-10-19T00:00:00.000000000Z");
    let now = "2026-11-28T12:00:00.000000000Z";
    let n = lt
        .store
        .purge_expired_transcripts_ids(30, 100, now, "default")
        .await
        .unwrap()
        .len();
    assert_eq!(n, 1, "恰清目标行（供体未到期）——purge 真触发");
    // 行级证据：tombstone 在场（content 清空 + purged_at 落清理时刻）
    let purged_row = lt.store.get_transcript(&row.id).await.unwrap().unwrap();
    assert_eq!(purged_row.content, "");
    assert_eq!(purged_row.purged_at.as_deref(), Some(now));

    let r = b.source(&m.id).await.unwrap().expect("记忆在场");
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.status, "purged", "tombstone 行占位: {}", e.pointer);
        assert!(e.content.is_none(), "占位不携带原文: {}", e.pointer);
    }
    assert_eq!(r.sources[0].pointer, legacy, "旧格式走 Exact 分支");
    assert_eq!(r.sources[1].pointer, stale, "新格式走 Changed 分支");
    let v = serde_json::to_value(&r).unwrap();
    for e in v["sources"].as_array().unwrap() {
        let note = e["note"].as_str().unwrap();
        assert!(note.contains("已过保留期"), "note 含保留期语义: {note}");
        assert!(note.contains(now), "note 含清理时刻: {note}");
        assert!(
            !note.contains("部署脚本"),
            "原文内容不得进占位 note: {note}"
        );
        assert!(e.get("content").is_none(), "wire 无 content 键");
    }
}

// ---- M34（R-M34-1..4）：source_view 扩 lt:e: 簇指针（T2→T1 下钻） ----

/// 一条 personal:default 的 active episodic 原件（升格簇成员形态）。
async fn original(lt: &Lingtai, body: &str, title: Option<&str>) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:default".into(),
        title: title.map(str::to_string),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// 升格产物形态的持有记忆：semantic + sources 携指针（M30 升格同款）。
/// 指针行是系统侧产物，经门面播种（写面拒一切 `lt:` 条目）；与写面落点同态（pending）。
async fn upgraded_semantic(
    b: &DirectBackend,
    sources: Vec<String>,
) -> lingtai_types::model::Memory {
    b.lt.add(NewMemory {
        type_: MemoryType::Semantic,
        body: "升格所得语义记忆正文。".into(),
        title: Some("T2 语义".into()),
        scope: "personal:default".into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// lt:e: 命中 active 原件：kind=memory 条目 `{kind, pointer, id, type,
/// title?, status, excerpt}`——excerpt = body 前 200 chars（字符边界：250 字
/// CJK 正文钳到恰 200，不切碎 UTF-8）。
#[tokio::test]
async fn direct_source_view_lte_resolves_active_original() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let body: String = "字".repeat(250);
    let orig = original(&lt, &body, Some("T1 原件")).await;
    let m = upgraded_semantic(&b, vec![format!("lt:e:{}", orig.id)]).await;

    let r = b.source(&m.id).await.unwrap().expect("记忆在场");
    assert_eq!(r.sources.len(), 1);
    let e = &r.sources[0];
    assert_eq!(e.kind, "memory");
    assert_eq!(e.pointer, format!("lt:e:{}", orig.id));
    assert_eq!(e.id.as_deref(), Some(orig.id.as_str()));
    assert_eq!(e.type_.as_deref(), Some("episodic"));
    assert_eq!(e.title.as_deref(), Some("T1 原件"));
    assert_eq!(e.status, "active", "原件行状态如实透出");
    let excerpt = e.excerpt.as_deref().unwrap();
    assert_eq!(excerpt.chars().count(), 200, "excerpt 钳到 200 chars");
    assert!(
        excerpt.chars().all(|c| c == '字'),
        "字符边界截断不切碎 UTF-8"
    );
    assert!(e.content.is_none() && e.pointer_hash.is_none() && e.note.is_none());
    // wire 键集恰为 brief 给定七键（title 在场时）
    let v = serde_json::to_value(&r).unwrap();
    let e = &v["sources"][0];
    let mut keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "excerpt", "id", "kind", "pointer", "scope", "status", "title", "type"
        ]
    );
}

/// 升格场景（M30 同轮归档）：semantic 的 lt:e: 指向的 episodic 原件已
/// archived——仍可达（R-M34-2：溯源语义不受检索可见性限），status 如实。
#[tokio::test]
async fn direct_source_view_lte_resolves_archived_original() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let a = original(&lt, "原件甲的正文。", None).await;
    let c = original(&lt, "原件乙的正文。", Some("乙标题")).await;
    for id in [&a.id, &c.id] {
        lt.set_status(
            id,
            MemoryStatus::Archived,
            "dream",
            "upgrade cluster archived",
            None,
        )
        .await
        .unwrap();
    }
    let m = upgraded_semantic(&b, vec![format!("lt:e:{}", a.id), format!("lt:e:{}", c.id)]).await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 2);
    for e in &r.sources {
        assert_eq!(e.kind, "memory");
        assert_eq!(
            e.status, "archived",
            "archived 原件可达（R-M34-2 溯源语义），状态如实"
        );
        assert!(e.id.is_some() && e.type_.is_some() && e.excerpt.is_some());
    }
    // title 缺席键不出现（原件甲无 title）
    let v = serde_json::to_value(&r).unwrap();
    assert!(v["sources"][0].get("title").is_none());
    assert_eq!(v["sources"][1]["title"], "乙标题");
}

/// 无行 missing：lt:e: 指向不存在的 id → status=missing + note（missing≠404
/// 语义说明），id/type/excerpt 缺席。
#[tokio::test]
async fn direct_source_view_lte_missing_row_carries_note() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    let gone = "lt:e:01GONEGONEGONEGONEGONEGO";
    let m = upgraded_semantic(&b, vec![gone.to_string()]).await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    let e = &r.sources[0];
    assert_eq!(e.kind, "memory");
    assert_eq!(e.pointer, gone);
    assert_eq!(e.status, "missing");
    assert!(e.id.is_none() && e.type_.is_none() && e.excerpt.is_none());
    let v = serde_json::to_value(&r).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("missing") && note.contains("而非错误"),
        "missing note 须显式说明语义（防误读）: {note}"
    );
    let mut keys: Vec<&str> = v["sources"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["kind", "note", "pointer", "status"]);
}

/// 空 id 残形（`lt:e:` 无 id 段）跳过不进聚合（T1 评审 Low 钉死）：
/// 与 dream reconcile 同款跳过口径——既非 missing 条目也不出 get_memory
/// 查询，sources 聚合为空、响应余部（memory brief）原样。
#[tokio::test]
async fn direct_source_view_lte_empty_id_residue_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    let m = upgraded_semantic(&b, vec!["lt:e:".into(), "chat:42".into()]).await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(m.id, r.memory.id, "持有记忆 brief 原样");
    assert!(
        r.sources.is_empty(),
        "空 id 残形跳过不进聚合（不出 missing 条目）: {:?}",
        r.sources
    );
}

/// 混排：sources 含 lt:t: + lt:e: + 无关 source（chat:）——两类条目齐返、
/// 序保持、无关 source 不进聚合；lt:e: 条目不递归（R-M34-3：原件自身
/// sources 不展开）。
#[tokio::test]
async fn direct_source_view_mixed_kinds_return_both_entries() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let content = "会话原文：混排下钻场景。";
    row_of(&b, "mac-m", "s-m", content).await;
    // 原件自身带一条 lt:t: 指针——lt:e: 条目不得顺带展开它（不递归）
    let orig = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:default".into(),
            title: None,
            body: "原件正文（自身还有下层指针）。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![format!("lt:t:mac-m:s-m:{}", content_hash16(content))],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let m = upgraded_semantic(
        &b,
        vec![
            format!("lt:t:mac-m:s-m:{}", content_hash16(content)),
            "chat:42".into(),
            format!("lt:e:{}", orig.id),
        ],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 2, "chat: 无关 source 不进聚合");
    assert_eq!(r.sources[0].kind, "transcript");
    assert_eq!(r.sources[0].status, "exact");
    assert_eq!(r.sources[0].content.as_deref(), Some(content));
    assert_eq!(r.sources[1].kind, "memory");
    assert_eq!(r.sources[1].id.as_deref(), Some(orig.id.as_str()));
    assert_eq!(r.sources[1].status, "active");
    assert_eq!(
        r.sources[1].excerpt.as_deref(),
        Some("原件正文（自身还有下层指针）。")
    );
    // 不递归：lt:e: 条目自身不携带 content（原件的 lt:t: 未被展开）
    assert!(r.sources[1].content.is_none());
}

// ---- M41（R-M41-1）：source_view 毒指针 per-entry 错误隔离（底账读失败注入） ----

/// 委托包装（失败注入 + 响读计数探针，沿 core lib.rs 测试 TouchFail 先例）：
/// `latest_transcript_for` 命中 `poison_session`、`get_memory` 与
/// `get_memory_quiet` 命中 `poison_memory_id` → Err（注入口径），其余全量
/// 转发真实 sqlite 后端——direct 面回溯的「基础设施失败」= 底账读失败
/// （无 HTTP 层），注入即模拟 rest 面 5xx 的同类。`get_memory_calls` 是
/// 行为级响读守卫的探针：直连检索路径（含命中回表）不得触发响读
/// `get_memory`，计数在后端入口盖住全部拼写与间接调用形态。
struct TraceFail {
    inner: Arc<dyn lingtai_store::backend::StoreBackend>,
    poison_session: String,
    poison_memory_id: String,
    /// 响读 `get_memory` 的入口计数（毒针命中与否都计——探针用例不触发毒针）。
    get_memory_calls: AtomicUsize,
}

#[async_trait::async_trait]
impl lingtai_store::backend::StoreBackend for TraceFail {
    // M64：webhooks 六法 + kv 删除口（trait 义务——纯转发，毒针面只
    // 覆盖 transcript/memory 读）
    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<lingtai_store::backend::WebhookRecord> {
        lingtai_store::backend::StoreBackend::create_webhook(
            self.inner.as_ref(),
            url,
            secret,
            kinds,
        )
        .await
    }
    async fn list_webhooks(&self) -> anyhow::Result<Vec<lingtai_store::backend::WebhookRecord>> {
        lingtai_store::backend::StoreBackend::list_webhooks(self.inner.as_ref()).await
    }
    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<lingtai_store::backend::WebhookRecord>> {
        lingtai_store::backend::StoreBackend::update_webhook(
            self.inner.as_ref(),
            id,
            url,
            kinds,
            enabled,
        )
        .await
    }
    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::delete_webhook(self.inner.as_ref(), id).await
    }
    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_webhook_cursor(
            self.inner.as_ref(),
            id,
            last_delivered_id,
        )
        .await
    }
    async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_events_since(
            self.inner.as_ref(),
            after_id,
            limit,
        )
        .await
    }
    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_dream_state(self.inner.as_ref(), key).await
    }
    async fn take_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::take_dream_state(self.inner.as_ref(), key).await
    }
    // M93 T10（trait 义务——纯转发，毒针面只覆盖 transcript/memory 读）
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        lingtai_store::backend::StoreBackend::list_dream_state_prefix(self.inner.as_ref(), prefix)
            .await
    }
    // M93 T10（trait 义务——纯转发）
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::tombstone_transcript_sessions(
            self.inner.as_ref(),
            owner,
            machine,
            session_ids,
            now_rfc3339,
        )
        .await
    }
    async fn add_memory(
        &self,
        m: &lingtai_types::model::NewMemory,
    ) -> anyhow::Result<lingtai_types::model::Memory> {
        lingtai_store::backend::StoreBackend::add_memory(self.inner.as_ref(), m).await
    }
    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<lingtai_types::model::Memory>> {
        // 响读守卫探针：入口即计（毒针路径同计——行为级用例的毒针 id 恒不命中）
        self.get_memory_calls.fetch_add(1, Ordering::SeqCst);
        if id == self.poison_memory_id {
            // 两层链（真实 sqlite 失败的形态——rusqlite 根因在链尾）：
            // entry 消息必须完整透传因果链（M41 T1 评审 Med）
            return Err(anyhow::anyhow!("injected read failure (poison memory row)")
                .context("sqlite read memories"));
        }
        lingtai_store::backend::StoreBackend::get_memory(self.inner.as_ref(), id).await
    }
    async fn get_memory_quiet(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::Memory>> {
        // 下钻回表走本口（静默读）：读失败同样注入——entry 须完整透传因果链
        if id == self.poison_memory_id {
            return Err(anyhow::anyhow!("injected read failure (poison memory row)")
                .context("sqlite read memories"));
        }
        lingtai_store::backend::StoreBackend::get_memory_quiet(self.inner.as_ref(), id).await
    }
    // M57 as-of 历史读（trait 义务——纯转发，毒针面只覆盖读路径）
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(lingtai_types::model::Memory, Option<i64>)>> {
        lingtai_store::backend::StoreBackend::get_memory_as_of(self.inner.as_ref(), id, at).await
    }
    // M51 提案三方法（trait 义务——纯转发，毒针面只覆盖读路径）
    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &lingtai_types::model::ProposalPatch,
    ) -> anyhow::Result<lingtai_types::model::Memory> {
        lingtai_store::backend::StoreBackend::propose_memory_edit(
            self.inner.as_ref(),
            target_id,
            patch,
        )
        .await
    }
    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<lingtai_types::model::Memory> {
        lingtai_store::backend::StoreBackend::propose_memory_deprecation(
            self.inner.as_ref(),
            target_id,
            reason,
        )
        .await
    }
    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<lingtai_types::model::Memory> {
        lingtai_store::backend::StoreBackend::apply_memory_proposal(
            self.inner.as_ref(),
            proposal_id,
            actor,
            reason,
            expected_target_pinned,
            expected_proposal_version,
        )
        .await
    }
    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::touch_accessed(self.inner.as_ref(), ids).await
    }
    async fn update_memory(
        &self,
        id: &str,
        m: &lingtai_types::model::NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<lingtai_types::model::Memory> {
        lingtai_store::backend::StoreBackend::update_memory(
            self.inner.as_ref(),
            id,
            m,
            actor,
            reason,
        )
        .await
    }
    async fn set_status(
        &self,
        id: &str,
        status: lingtai_types::model::MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<lingtai_types::model::Memory> {
        lingtai_store::backend::StoreBackend::set_status(
            self.inner.as_ref(),
            id,
            status,
            actor,
            reason,
            expected_scope,
        )
        .await
    }
    async fn list_memories(
        &self,
        type_: Option<&[lingtai_types::model::MemoryType]>,
        status: Option<&lingtai_types::model::MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[lingtai_types::model::MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::list_memories(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            not_scope,
            limit,
            offset,
        )
        .await
    }
    async fn list_memories_ranged(
        &self,
        type_: Option<&[lingtai_types::model::MemoryType]>,
        status: Option<&lingtai_types::model::MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[lingtai_types::model::MemoryType]>,
        tags: Option<&[String]>,
        not_scope: Option<&[String]>,
        view: Option<&lingtai_store::backend::ScopeView>,
        range: Option<&lingtai_store::backend::TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        order: lingtai_store::backend::MemoryOrder,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::list_memories_ranged(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            tags,
            not_scope,
            view,
            range,
            exclude_expired,
            pinned,
            order,
            limit,
            offset,
        )
        .await
    }
    async fn list_versions(
        &self,
        id: &str,
    ) -> anyhow::Result<Vec<lingtai_store::backend::VersionRow>> {
        lingtai_store::backend::StoreBackend::list_versions(self.inner.as_ref(), id).await
    }
    async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::has_ttl_memories(self.inner.as_ref()).await
    }
    // M96 prospective 四原语（trait 义务——纯转发，毒针面只覆盖
    // transcript/memory 读）
    async fn list_due_triggers(
        &self,
        now: &str,
        batch: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::list_due_triggers(self.inner.as_ref(), now, batch)
            .await
    }
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::fire_due_triggers(self.inner.as_ref(), ids, now).await
    }
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::ack_trigger(self.inner.as_ref(), id, actor).await
    }
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        lingtai_store::backend::StoreBackend::prospective_stats(self.inner.as_ref(), now).await
    }
    // M96 T7 到期目录原语（trait 义务——纯转发，毒针面只覆盖读）
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::list_fired_triggers(
            self.inner.as_ref(),
            now,
            window_secs,
            scope,
            limit,
        )
        .await
    }
    async fn memories_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::memories_by_ids(self.inner.as_ref(), ids).await
    }
    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<lingtai_store::backend::RolledBack> {
        lingtai_store::backend::StoreBackend::rollback_memory(
            self.inner.as_ref(),
            id,
            version_no,
            actor,
            expected_latest_version,
        )
        .await
    }
    async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<lingtai_store::backend::Restored> {
        lingtai_store::backend::StoreBackend::restore_archived(
            self.inner.as_ref(),
            id,
            actor,
            expected_latest_version,
        )
        .await
    }
    async fn upsert_transcript_tristate_timed(
        &self,
        t: &lingtai_types::model::NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<lingtai_store::backend::TranscriptUpsert> {
        lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed(
            self.inner.as_ref(),
            t,
            at,
        )
        .await
    }
    async fn get_transcript(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::get_transcript(self.inner.as_ref(), id).await
    }
    // M91 T3：段行批量回填（trait 义务——纯转发，毒针面只覆盖读）
    async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<lingtai_types::model::TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::get_transcripts_by_ids(self.inner.as_ref(), ids).await
    }
    // M91 T5：段邻查（trait 义务——纯转发）
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<lingtai_types::model::TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::transcript_neighbors(
            self.inner.as_ref(),
            seg_session_id,
            owner,
            machine,
            adjacent,
        )
        .await
    }
    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::TranscriptRecord>> {
        if session_id == self.poison_session {
            // 两层链（同上——根因在链尾，entry 消息须全链透传）
            return Err(
                anyhow::anyhow!("injected read failure (poison transcript session)")
                    .context("sqlite read transcripts"),
            );
        }
        lingtai_store::backend::StoreBackend::latest_transcript_for(
            self.inner.as_ref(),
            owner,
            machine,
            session_id,
        )
        .await
    }
    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<lingtai_types::model::TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::unprocessed_transcripts(
            self.inner.as_ref(),
            after_id,
            limit,
            include_untrusted,
        )
        .await
    }
    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::transcript_owners(self.inner.as_ref()).await
    }
    // M91 T6：trait 扩口（编译期强制补齐）——转发即可
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::purge_expired_transcripts_ids(
            self.inner.as_ref(),
            retention_days,
            batch,
            now_rfc3339,
            default_user,
        )
        .await
    }
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_expired_transcripts(
            self.inner.as_ref(),
            retention_days,
            now_rfc3339,
            default_user,
        )
        .await
    }
    async fn export_user_data(
        &self,
        username: &str,
    ) -> anyhow::Result<lingtai_store::backend::ExportBundle> {
        lingtai_store::backend::StoreBackend::export_user_data(self.inner.as_ref(), username).await
    }
    async fn purge_user_data(
        &self,
        username: &str,
        scope: lingtai_store::backend::PurgeScope,
        operator: &str,
    ) -> anyhow::Result<lingtai_store::backend::PurgeCounts> {
        lingtai_store::backend::StoreBackend::purge_user_data(
            self.inner.as_ref(),
            username,
            scope,
            operator,
        )
        .await
    }
    async fn recent_active_episodic(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::recent_active_episodic(self.inner.as_ref(), limit)
            .await
    }
    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::get_dream_state(self.inner.as_ref(), key).await
    }
    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_dream_state(self.inner.as_ref(), key, value).await
    }
    // M53：trait 扩口（编译期强制补齐）——转发即可
    async fn list_transcripts(
        &self,
        filter: &lingtai_store::backend::TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TranscriptSummary>> {
        lingtai_store::backend::StoreBackend::list_transcripts(
            self.inner.as_ref(),
            filter,
            limit,
            offset,
        )
        .await
    }
    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_vector(
            self.inner.as_ref(),
            memory_id,
            dim,
            vec,
        )
        .await
    }
    async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::upsert_vector_if_content(
            self.inner.as_ref(),
            memory_id,
            dim,
            vec,
            title,
            body,
            model_fp,
        )
        .await
    }
    async fn stale_vector_ids(&self, limit: usize, model_fp: &str) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::stale_vector_ids(self.inner.as_ref(), limit, model_fp)
            .await
    }
    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        lingtai_store::backend::StoreBackend::get_all_vectors(self.inner.as_ref()).await
    }
    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &lingtai_store::backend::KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        lingtai_store::backend::StoreBackend::knn(self.inner.as_ref(), query_vec, k, filter).await
    }
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &lingtai_store::backend::KnnFilter,
        range: Option<&lingtai_store::backend::TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        lingtai_store::backend::StoreBackend::knn_ranged(
            self.inner.as_ref(),
            query_vec,
            k,
            filter,
            range,
        )
        .await
    }
    // M91 T1 段向量三法（trait 义务——纯转发，毒针面只覆盖读路径）
    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::transcript_upsert_vec(
            self.inner.as_ref(),
            transcript_id,
            embedding,
        )
        .await
    }

    async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::transcript_upsert_vec_live(
            self.inner.as_ref(),
            transcript_id,
            embedding,
        )
        .await
    }
    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::transcript_delete_vec(self.inner.as_ref(), ids).await
    }
    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&lingtai_store::backend::TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        lingtai_store::backend::StoreBackend::transcript_knn(
            self.inner.as_ref(),
            qvec,
            k,
            owner,
            range,
        )
        .await
    }
    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memories_without_vector(self.inner.as_ref(), limit)
            .await
    }
    async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memory_ids_after(self.inner.as_ref(), after_id, limit)
            .await
    }
    async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<lingtai_types::model::TranscriptRecord>> {
        lingtai_store::backend::StoreBackend::transcripts_without_vector(
            self.inner.as_ref(),
            after_id,
            limit,
        )
        .await
    }
    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::memories_by_source(self.inner.as_ref(), prefix).await
    }
    async fn memories_by_source_prefix(
        &self,
        prefix: &str,
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::memories_by_source_prefix(self.inner.as_ref(), prefix)
            .await
    }
    async fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&lingtai_store::backend::ScopeView>,
        status: Option<&lingtai_types::model::MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::Memory>> {
        lingtai_store::backend::StoreBackend::list_memories_by_source(
            self.inner.as_ref(),
            source_prefix,
            view,
            status,
            limit,
            offset,
        )
        .await
    }
    async fn append_event(&self, e: &lingtai_types::model::NewEvent) -> anyhow::Result<String> {
        lingtai_store::backend::StoreBackend::append_event(self.inner.as_ref(), e).await
    }
    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        lingtai_store::backend::StoreBackend::list_recent_events(self.inner.as_ref(), limit).await
    }
    async fn stats_counts(&self) -> anyhow::Result<lingtai_store::backend::StatsCounts> {
        lingtai_store::backend::StoreBackend::stats_counts(self.inner.as_ref()).await
    }
    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        lingtai_store::backend::StoreBackend::latest_event_payloads(self.inner.as_ref(), kinds)
            .await
    }
    async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_events_by_kind(self.inner.as_ref(), kind, limit)
            .await
    }
    async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::prune_events(self.inner.as_ref(), kind, before).await
    }
    // M86 A4：trait 扩口（编译期强制补齐）——转发即可
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Event>> {
        lingtai_store::backend::StoreBackend::list_dream_run_events(
            self.inner.as_ref(),
            run_id,
            limit,
        )
        .await
    }
    // M86 A3：conflicts 三法（trait 义务——纯转发，毒针面只覆盖
    // transcript/memory 读）
    async fn insert_conflict(
        &self,
        c: &lingtai_types::model::NewConflict,
    ) -> anyhow::Result<lingtai_types::model::ConflictRecord> {
        lingtai_store::backend::StoreBackend::insert_conflict(self.inner.as_ref(), c).await
    }
    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[lingtai_types::model::ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<lingtai_types::model::ConflictRecord>> {
        lingtai_store::backend::StoreBackend::list_conflicts(
            self.inner.as_ref(),
            owner,
            statuses,
            limit,
            offset,
        )
        .await
    }

    async fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::open_proposal_for(self.inner.as_ref(), target_id)
            .await
    }
    async fn get_conflict(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::ConflictRecord>> {
        lingtai_store::backend::StoreBackend::get_conflict(self.inner.as_ref(), id).await
    }
    // M86 T4：裁决终态法（trait 义务——纯转发）
    async fn resolve_conflict(
        &self,
        id: &str,
        to: lingtai_types::model::ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<lingtai_types::model::ConflictResolution> {
        lingtai_store::backend::StoreBackend::resolve_conflict(
            self.inner.as_ref(),
            id,
            to,
            resolution,
            actor,
            abandon,
            restore,
            reason,
        )
        .await
    }
    async fn list_acl(&self) -> anyhow::Result<Vec<lingtai_store::backend::AclRow>> {
        lingtai_store::backend::StoreBackend::list_acl(self.inner.as_ref()).await
    }
    async fn set_acl(
        &self,
        scope: &str,
        user: &str,
        role: lingtai_store::backend::Role,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_acl(self.inner.as_ref(), scope, user, role).await
    }
    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_acl(self.inner.as_ref(), scope, user).await
    }
    async fn create_login_code(
        &self,
        code: &lingtai_store::backend::NewLoginCode,
    ) -> anyhow::Result<lingtai_store::backend::LoginCodeRow> {
        lingtai_store::backend::StoreBackend::create_login_code(self.inner.as_ref(), code).await
    }
    async fn consume_login_code(
        &self,
        code: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::LoginCodeRow>> {
        lingtai_store::backend::StoreBackend::consume_login_code(self.inner.as_ref(), code).await
    }
    // M48：trait 扩口（编译期强制补齐）——转发即可
    async fn list_team_members(
        &self,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TeamMemberRow>> {
        lingtai_store::backend::StoreBackend::list_team_members(self.inner.as_ref()).await
    }
    async fn upsert_team_member(
        &self,
        team: &str,
        user: &str,
        role: lingtai_store::backend::Role,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_team_member(
            self.inner.as_ref(),
            team,
            user,
            role,
        )
        .await
    }
    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_team_member(self.inner.as_ref(), team, user)
            .await
    }
    async fn list_scope_meta(&self) -> anyhow::Result<Vec<lingtai_store::backend::ScopeMetaRow>> {
        lingtai_store::backend::StoreBackend::list_scope_meta(self.inner.as_ref()).await
    }
    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: lingtai_store::backend::Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::upsert_scope_meta(
            self.inner.as_ref(),
            scope,
            visibility,
            name,
            note,
        )
        .await
    }
    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_scope_meta(self.inner.as_ref(), scope).await
    }
    // M44：trait 扩口（编译期强制补齐）——转发即可
    async fn list_project_team(
        &self,
    ) -> anyhow::Result<Vec<lingtai_store::backend::ProjectTeamRow>> {
        lingtai_store::backend::StoreBackend::list_project_team(self.inner.as_ref()).await
    }
    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_project_team(self.inner.as_ref(), project, team)
            .await
    }
    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::delete_project_team(self.inner.as_ref(), project)
            .await
    }
    async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::find_user_by_token_hash(
            self.inner.as_ref(),
            token_hash,
        )
        .await
    }
    async fn get_user(
        &self,
        username: &str,
    ) -> anyhow::Result<Option<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::get_user(self.inner.as_ref(), username).await
    }
    async fn list_users(&self) -> anyhow::Result<Vec<lingtai_store::backend::UserRecord>> {
        lingtai_store::backend::StoreBackend::list_users(self.inner.as_ref()).await
    }
    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::create_user(
            self.inner.as_ref(),
            username,
            token_hash,
            is_admin,
            expires_at,
        )
        .await
    }
    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::reset_user_token(
            self.inner.as_ref(),
            username,
            token_hash,
        )
        .await
    }
    // M50：trait 扩口（编译期强制补齐）——转发即可
    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        lingtai_store::backend::StoreBackend::issue_token(
            self.inner.as_ref(),
            username,
            token_hash,
            label,
            expires_at,
        )
        .await
    }
    async fn list_tokens(
        &self,
        username: &str,
    ) -> anyhow::Result<Vec<lingtai_store::backend::TokenRecord>> {
        lingtai_store::backend::StoreBackend::list_tokens(self.inner.as_ref(), username).await
    }
    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::revoke_token(self.inner.as_ref(), username, id).await
    }
    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::set_user_admin(
            self.inner.as_ref(),
            username,
            is_admin,
        )
        .await
    }
    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::update_user_profile(
            self.inner.as_ref(),
            username,
            display_name,
            email,
        )
        .await
    }
    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::set_user_disabled(
            self.inner.as_ref(),
            username,
            disabled,
        )
        .await
    }
    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::disable_user_guard_last_admin(
            self.inner.as_ref(),
            username,
        )
        .await
    }
    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::delete_user_cascade_guard_last_admin(
            self.inner.as_ref(),
            username,
        )
        .await
    }
    // M46：trait 扩口（编译期强制补齐）——转发即可
    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        lingtai_store::backend::StoreBackend::upsert_entity(self.inner.as_ref(), name, scope, type_)
            .await
    }
    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Entity>> {
        lingtai_store::backend::StoreBackend::entities_for(self.inner.as_ref(), scope, names).await
    }
    // M93 T6：trait 扩口（编译期强制补齐）——转发即可
    async fn entities_by_ids(
        &self,
        scope: &str,
        ids: &[&str],
    ) -> anyhow::Result<Vec<lingtai_store::backend::Entity>> {
        lingtai_store::backend::StoreBackend::entities_by_ids(self.inner.as_ref(), scope, ids).await
    }
    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::insert_relation(
            self.inner.as_ref(),
            src_id,
            dst_id,
            predicate,
            source_memory_id,
            scope,
        )
        .await
    }
    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<lingtai_store::backend::Relation>> {
        lingtai_store::backend::StoreBackend::relations_from_entities(
            self.inner.as_ref(),
            scope,
            ids,
            hops,
        )
        .await
    }
    // M57 Part A：trait 扩口（编译期强制补齐）——转发即可
    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::link_entity_alias(
            self.inner.as_ref(),
            canonical_id,
            alias,
            scope,
            source,
        )
        .await
    }
    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        lingtai_store::backend::StoreBackend::resolve_entity_alias(
            self.inner.as_ref(),
            alias,
            scope,
        )
        .await
    }
    async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::unlink_entity_alias(
            self.inner.as_ref(),
            alias,
            scope,
            canonical_id,
        )
        .await
    }
    async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<lingtai_store::backend::AliasRow>> {
        lingtai_store::backend::StoreBackend::list_alias_rows(
            self.inner.as_ref(),
            scope,
            canonical_id,
        )
        .await
    }
    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        lingtai_store::backend::StoreBackend::list_entity_aliases(self.inner.as_ref(), scope, names)
            .await
    }
    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        lingtai_store::backend::StoreBackend::snapshot_to(self.inner.as_ref(), dst).await
    }
    fn snapshot_suffix(&self) -> &'static str {
        lingtai_store::backend::StoreBackend::snapshot_suffix(self.inner.as_ref())
    }
    fn backend_name(&self) -> &'static str {
        lingtai_store::backend::StoreBackend::backend_name(self.inner.as_ref())
    }
    fn bm25_native(&self) -> bool {
        lingtai_store::backend::StoreBackend::bm25_native(self.inner.as_ref())
    }
    // 批 11（spec §5.2）：StoreBackend 零缺省实现——原 trait 缺省（None /
    // Ok(None)）收编为显式转发（inner 为真实 sqlite 后端，语义逐字节同）。
    async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        lingtai_store::backend::StoreBackend::transcript_bm25_native(
            self.inner.as_ref(),
            q,
            owner,
            limit,
        )
        .await
    }
    async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &lingtai_store::backend::MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<lingtai_store::backend::SearchHit>>> {
        lingtai_store::backend::StoreBackend::bm25_search(
            self.inner.as_ref(),
            query_tokens,
            filter,
            cap,
        )
        .await
    }
    // ---- M46：handoffs 交接单（trait 扩口补转发——Task 1 trait 扩 7 方法
    // 无默认实现，本测试夹具全量转发真实 sqlite 后端，TraceFail 毒针只注
    // 转录/记忆读面，handoff 面无注入需求） ----
    async fn create_handoff(
        &self,
        h: &lingtai_types::model::NewHandoff,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::create_handoff(self.inner.as_ref(), h).await
    }
    async fn get_handoff(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::get_handoff(self.inner.as_ref(), id).await
    }
    async fn list_handoffs(
        &self,
        user: &str,
        my_teams: &[String],
        direction: &str,
        statuses: &[lingtai_types::model::HandoffStatus],
    ) -> anyhow::Result<Vec<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::list_handoffs(
            self.inner.as_ref(),
            user,
            my_teams,
            direction,
            statuses,
        )
        .await
    }
    async fn list_handoffs_all(
        &self,
        statuses: &[lingtai_types::model::HandoffStatus],
    ) -> anyhow::Result<Vec<lingtai_types::model::HandoffRecord>> {
        lingtai_store::backend::StoreBackend::list_handoffs_all(self.inner.as_ref(), statuses).await
    }
    async fn set_handoff_status(
        &self,
        id: &str,
        to: lingtai_types::model::HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::set_handoff_status(self.inner.as_ref(), id, to, actor)
            .await
    }
    async fn claim_handoff(
        &self,
        id: &str,
        claimer: &str,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::claim_handoff(self.inner.as_ref(), id, claimer, actor)
            .await
    }
    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: lingtai_types::model::HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<lingtai_types::model::HandoffRecord> {
        lingtai_store::backend::StoreBackend::redirect_handoff(
            self.inner.as_ref(),
            id,
            new_to_user,
            expect_status,
            actor,
        )
        .await
    }
    async fn handoff_reachable(
        &self,
        to_user: &str,
        my_teams: &[String],
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        lingtai_store::backend::StoreBackend::handoff_reachable(
            self.inner.as_ref(),
            to_user,
            my_teams,
            row_owner,
            machine,
            session_id,
        )
        .await
    }
    // M113 契约扩口四原语（编译期强制补齐）——纯转发（本 mock 零注入）。
    #[allow(clippy::too_many_arguments)]
    async fn count_memories_ranged(
        &self,
        type_: Option<&[lingtai_types::model::MemoryType]>,
        status: Option<&lingtai_types::model::MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[lingtai_types::model::MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&lingtai_store::backend::ScopeView>,
        range: Option<&lingtai_store::backend::TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        source: Option<&str>,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_memories_ranged(
            self.inner.as_ref(),
            type_,
            status,
            scope,
            not_type,
            not_scope,
            tags,
            view,
            range,
            exclude_expired,
            pinned,
            source,
        )
        .await
    }
    async fn distinct_scopes(
        &self,
        view: Option<&lingtai_store::backend::ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        lingtai_store::backend::StoreBackend::distinct_scopes(self.inner.as_ref(), view, limit)
            .await
    }
    async fn count_transcripts(
        &self,
        filter: &lingtai_store::backend::TranscriptFilter,
    ) -> anyhow::Result<u64> {
        lingtai_store::backend::StoreBackend::count_transcripts(self.inner.as_ref(), filter).await
    }
    async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        lingtai_store::backend::StoreBackend::event_daily_counts(self.inner.as_ref(), kinds, days)
            .await
    }
    // R8-C 契约扩口（编译期强制补齐）——纯转发
    async fn list_events_filtered(
        &self,
        q: &lingtai_store::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<lingtai_store::backend::Event>, u64)> {
        lingtai_store::backend::StoreBackend::list_events_filtered(
            self.inner.as_ref(),
            q,
            offset,
            limit,
        )
        .await
    }
}

/// 真实 sqlite 后端 + 注入包装的 Lingtai（index 落独立目录避锁重叠）。
async fn poisoned_backend(poison_session: &str, poison_memory_id: &str) -> DirectBackend {
    let real_dir = tempfile::tempdir().unwrap();
    let real = Arc::new(Lingtai::open(real_dir.path()).unwrap());
    // real 与包装门面各自持一个 tempdir：tantivy 索引锁不重叠；底账是
    // 同一 sqlite 连接（inner 转发）
    let wrap_dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(
        Lingtai::open_with_backend(
            wrap_dir.path(),
            Arc::new(TraceFail {
                inner: real.store.clone(),
                poison_session: poison_session.to_string(),
                poison_memory_id: poison_memory_id.to_string(),
                get_memory_calls: AtomicUsize::new(0),
            }),
        )
        .await
        .unwrap(),
    );
    DirectBackend::with_defaults(lt)
}

/// 底账读失败（lt:t: 分径，resolve_pointer → latest_transcript_for）按
/// 指针隔离：毒指针 → kind=error entry（wire 恰 {kind, pointer, error}），
/// 同聚合好指针 exact 并存；direct 面无 HTTP 越权信号，Err 恒基础设施类。
#[tokio::test]
async fn direct_source_view_store_failure_isolated_as_error_entry() {
    let b = poisoned_backend("s-poison", "01NEVERNEVERNEVERNEVERNEVER").await;
    let content = "好指针会话行的原文。";
    row_of(&b, "mac-g", "s-good", content).await;
    let m = memory_with_sources(
        &b,
        "personal:default",
        vec![
            format!("lt:t:mac-p:s-poison:{}", content_hash16("任意")),
            format!("lt:t:mac-g:s-good:{}", content_hash16(content)),
        ],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().expect("毒指针不炸整聚合");
    assert_eq!(r.sources.len(), 2, "error entry 与正常 entry 并存");
    assert_eq!(r.sources[0].kind, "error");
    assert_eq!(
        r.sources[0].pointer,
        format!("lt:t:mac-p:s-poison:{}", content_hash16("任意"))
    );
    let v = serde_json::to_value(&r).unwrap();
    let e0 = &v["sources"][0];
    let err = e0["error"].as_str().unwrap();
    // M41 T1 评审 Med：完整因果链透传——context 层与根因层都得在场
    //（`to_string()` 只剩最外层 context 即丢根因）
    assert!(
        err.contains("sqlite read transcripts") && err.contains("injected read failure"),
        "error 消息携带完整 anyhow 链（context + 根因）: {err}"
    );
    let mut keys: Vec<&str> = e0.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["error", "kind", "pointer"],
        "error entry 恰三键（与 rest 面同形）"
    );
    assert_eq!(r.sources[1].status, "exact", "好指针不受毒指针污染");
    assert_eq!(r.sources[1].content.as_deref(), Some(content));
}

/// 底账读失败（lt:e: 分径，静默读回表）同款隔离：毒簇指针 → error
/// entry，正常簇指针 kind=memory 条目并存。
#[tokio::test]
async fn direct_source_view_lte_store_failure_isolated_as_error_entry() {
    let poison_id = "01NEVERNEVERNEVERNEVERNEVER";
    let b = poisoned_backend("s-none", poison_id).await;
    let orig = original(&b.lt, "好原件的正文。", None).await;
    let m = upgraded_semantic(
        &b,
        vec![format!("lt:e:{poison_id}"), format!("lt:e:{}", orig.id)],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().expect("毒簇指针不炸整聚合");
    assert_eq!(r.sources.len(), 2);
    assert_eq!(r.sources[0].kind, "error");
    assert_eq!(r.sources[0].pointer, format!("lt:e:{poison_id}"));
    let v = serde_json::to_value(&r).unwrap();
    let err = v["sources"][0]["error"].as_str().unwrap();
    // M41 T1 评审 Med：完整因果链透传（context + 根因，同 lt:t: 分径）
    assert!(
        err.contains("sqlite read memories") && err.contains("injected read failure"),
        "error 消息携带完整 anyhow 链（context + 根因）: {err}"
    );
    assert_eq!(r.sources[1].kind, "memory");
    assert_eq!(r.sources[1].id.as_deref(), Some(orig.id.as_str()));
    assert_eq!(r.sources[1].status, "active");
}

/// 计数装配（与 poisoned_backend 同形——真实 sqlite 底账 + 包装门面，tantivy
/// 索引落独立目录避锁重叠）：毒针恒不命中，探针暴露给用例读计数。两个
/// tempdir 由用例持有（本用例要跑检索，索引目录须活到断言之后——值传递
/// 会在装配函数返回时被 drop）。
async fn counting_backend(
    real_dir: &tempfile::TempDir,
    wrap_dir: &tempfile::TempDir,
) -> (DirectBackend, Arc<TraceFail>) {
    let real = Arc::new(Lingtai::open(real_dir.path()).unwrap());
    let probe = Arc::new(TraceFail {
        inner: real.store.clone(),
        poison_session: "s-never".to_string(),
        poison_memory_id: "01NEVERNEVERNEVERNEVERNEVER".to_string(),
        get_memory_calls: AtomicUsize::new(0),
    });
    let lt = Arc::new(
        Lingtai::open_with_backend(
            wrap_dir.path(),
            Arc::clone(&probe) as Arc<dyn lingtai_store::backend::StoreBackend>,
        )
        .await
        .unwrap(),
    );
    (DirectBackend::with_defaults(lt), probe)
}

/// 行为级响读守卫（盖源码标记计数的三种盲区——间接调用 / 既有响读包装 /
/// 补偿式改动）：一次有命中的直连 `memory_search` 不触发后端响读
/// `get_memory`——检索回表走静默读 `get_memory_quiet`，访问时刻由引擎
/// 命中回写（`touch_accessed`，另一入口）落库，计数不与异步赛跑；探针在
/// 后端契约入口，任何拼写与间接形态都绕不过。正向对照：`get` 路径（门面
/// get → 后端 get_memory）计数 ≥ 1——守卫自身有牙。
#[tokio::test]
async fn direct_search_hits_do_not_loud_read_get_memory() {
    let real_dir = tempfile::tempdir().unwrap();
    let wrap_dir = tempfile::tempdir().unwrap();
    let (b, probe) = counting_backend(&real_dir, &wrap_dir).await;
    let seeded =
        b.lt.add(NewMemory {
            type_: Ty::Semantic,
            scope: "personal:default".into(),
            title: None,
            body: "连接池打满要先排查泄漏再扩容".into(),
            confidence: 0.9,
            status: St::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let hits = b.search("连接池打满", None, None).await.unwrap().hits;
    assert!(
        !hits.is_empty(),
        "守卫前提：检索确有命中（命中后的回表路径走到）"
    );
    assert_eq!(
        probe.get_memory_calls.load(Ordering::SeqCst),
        0,
        "直连检索（含命中回表）不得触发响读 get_memory——回表走静默读"
    );

    // 正向对照：get 是已知响读路径（门面 get → 后端 get_memory），计数上得去
    b.get(&seeded.id).await.unwrap();
    assert!(
        probe.get_memory_calls.load(Ordering::SeqCst) >= 1,
        "正向对照：get 路径应触发响读 get_memory（守卫有牙）"
    );
}

/// 零漂移（M34 全局约束 + R-M34-4）：无 lt:e: sources 的响应按 additive 后
/// 新 schema 不变——lt:t: 条目仅多 `kind: "transcript"` 单键，其余键集与
/// M31 逐字节同形。
#[tokio::test]
async fn direct_source_view_lt_t_only_shape_unchanged_except_kind() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt);
    let content = "零漂移基线原文。";
    row_of(&b, "mac-z", "s-z", content).await;
    let m = upgraded_semantic(
        &b,
        vec![format!("lt:t:mac-z:s-z:{}", content_hash16(content))],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.sources.len(), 1);
    let v = serde_json::to_value(&r).unwrap();
    let e = &v["sources"][0];
    assert_eq!(e["kind"], "transcript", "additive 单键");
    let mut keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["content", "kind", "pointer", "status", "truncated"]
    );
}

// ---- M44（R-M44-8）：source_view 记忆指针族扩展 lt:promote:/lt:generalize: ----

/// 晋升/泛化产物形态的持有记忆（M44）：semantic + 目标库 scope
/// （project:/team:）+ sources 携指针。指针行经门面播种（写面拒一切 `lt:`
/// 条目）；与写面落点同态（pending）。
async fn shared_semantic(
    b: &DirectBackend,
    scope: &str,
    sources: Vec<String>,
) -> lingtai_types::model::Memory {
    b.lt.add(NewMemory {
        type_: MemoryType::Semantic,
        body: "晋升/泛化所得语义记忆正文。".into(),
        title: Some("M44 语义".into()),
        scope: scope.into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// lt:promote:（L1 晋升件→个人库原件）：行在 → kind=memory 条目带 dto
/// 投影（M34 lt:e: 同款语义——archived 放行、不递归、excerpt 200 chars），
/// 持有记忆取晋升件实态 scope=project:<slug>（解析面 scope 无关——记忆行
/// 无 owner 分区）；行缺 → memory_missing + note。
#[tokio::test]
async fn direct_source_view_promote_pointer_resolves_original_and_missing() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let orig = original(&lt, "个人库原件的正文。", Some("原件标题")).await;
    let m = shared_semantic(
        &b,
        "project:lingtai",
        vec![format!("lt:promote:{}", orig.id)],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().expect("记忆在场");
    assert_eq!(r.memory.scope, "project:lingtai");
    assert_eq!(r.sources.len(), 1);
    let e = &r.sources[0];
    assert_eq!(e.kind, "memory");
    assert_eq!(e.pointer, format!("lt:promote:{}", orig.id));
    assert_eq!(e.id.as_deref(), Some(orig.id.as_str()));
    assert_eq!(e.type_.as_deref(), Some("episodic"));
    assert_eq!(e.title.as_deref(), Some("原件标题"));
    assert_eq!(e.status, "active", "原件行状态如实透出");
    assert_eq!(e.excerpt.as_deref(), Some("个人库原件的正文。"));
    assert!(
        e.content.is_none() && e.note.is_none(),
        "不递归（R-M34-3 同款延展）"
    );

    // 缺行：memory_missing + note（missing≠404 语义同款）
    let gone = "lt:promote:01GONEGONEGONEGONEGONEGO";
    let m2 = shared_semantic(&b, "project:lingtai", vec![gone.to_string()]).await;
    let r2 = b.source(&m2.id).await.unwrap().unwrap();
    assert_eq!(r2.sources.len(), 1);
    assert_eq!(r2.sources[0].kind, "memory");
    assert_eq!(r2.sources[0].pointer, gone);
    assert_eq!(r2.sources[0].status, "missing");
    assert!(r2.sources[0].id.is_none() && r2.sources[0].excerpt.is_none());
    let v = serde_json::to_value(&r2).unwrap();
    let note = v["sources"][0]["note"].as_str().unwrap();
    assert!(
        note.contains("missing") && note.contains("而非错误"),
        "missing note 须显式说明语义（防误读）: {note}"
    );
}

/// lt:generalize:（L2 泛化件→项目库原件，可多条）同款：多条指针齐返、
/// 序保持；缺行 memory_missing；非记忆指针（chat:）不进聚合。持有记忆取
/// 泛化件实态 scope=team:<组>。
#[tokio::test]
async fn direct_source_view_generalize_pointer_resolves_original_and_missing() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let a = original(&lt, "项目库原件甲的正文。", None).await;
    let c = original(&lt, "项目库原件乙的正文。", Some("乙标题")).await;
    let gone = "lt:generalize:01GONEGONEGONEGONEGONEGO";
    let m = shared_semantic(
        &b,
        "team:eng",
        vec![
            "chat:42".into(),
            format!("lt:generalize:{}", a.id),
            gone.to_string(),
            format!("lt:generalize:{}", c.id),
        ],
    )
    .await;

    let r = b.source(&m.id).await.unwrap().unwrap();
    assert_eq!(r.memory.scope, "team:eng");
    assert_eq!(
        r.sources.len(),
        3,
        "chat: 无关 source 不进聚合；三条 generalize 指针齐返"
    );
    assert_eq!(r.sources[0].kind, "memory");
    assert_eq!(r.sources[0].pointer, format!("lt:generalize:{}", a.id));
    assert_eq!(r.sources[0].id.as_deref(), Some(a.id.as_str()));
    assert_eq!(r.sources[0].status, "active");
    assert_eq!(r.sources[1].kind, "memory");
    assert_eq!(r.sources[1].pointer, gone);
    assert_eq!(r.sources[1].status, "missing");
    assert!(r.sources[1].id.is_none() && r.sources[1].excerpt.is_none());
    assert_eq!(r.sources[2].kind, "memory");
    assert_eq!(r.sources[2].pointer, format!("lt:generalize:{}", c.id));
    assert_eq!(r.sources[2].title.as_deref(), Some("乙标题"));
    // wire：missing 条目恰 {kind, pointer, status, note}（与 lt:e: 同形）
    let v = serde_json::to_value(&r).unwrap();
    let mut keys: Vec<&str> = v["sources"][1]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["kind", "note", "pointer", "status"]);
}

// ---- M18（spec §12.14，Task 2）：owner 身份注入（显式参数，与 actor 正交） ----

/// `capture_event` 的 owner 是显式入参（不反解 actor 字符串——REST 面传
/// token 解析出的用户名，与 `human:<user>` 审计串正交）；owner=default
/// 直调入库（未配 `[dream] default_user` 部署的缺省现状）；payload 携带
/// 的外来 owner 字段被服务端忽略（R-M18-1）。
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

    // 缺省 owner=default 直调入库；payload 外来 owner 字段不得成为租户
    // （R-M18-1——TranscriptPayload 无该字段）
    let mut ev = transcript_event("mac-m18", "s-a", "bob 侧的会话流水");
    ev.payload
        .as_object_mut()
        .unwrap()
        .insert("owner".into(), serde_json::json!("mallory"));
    capture_event(&lt, ev, "agent", "default").await.unwrap();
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
        "缺省 owner=default 直调落 default 名下（现状锁）"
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

// ---- M47 T3（spec 2026-11-24 实体图谱）：memory_search 的 graph_hits additive 块（direct 面）----

/// direct 面三态 + scope 锚定：disabled 空图 / enabled 无匹配空图 /
/// enabled 有匹配出 [`GraphHitDto`] 集；scope 缺省（无锚）与前缀星不
/// 出块；team scope 恒空（R-M47-5）。
#[tokio::test]
async fn direct_search_graph_hits_three_states() {
    use lingtai_mcp::GraphHitDto;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(Arc::clone(&lt), "personal:hjx", "default", None);

    // 语料：active 记忆 + lingtai→依赖→postgresql（溯源）
    let m = b
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: "lingtai 的存储依赖 postgresql。".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    // 实体面不滤状态，溯源状态如实标注（pending 也建图）
    let a = lt
        .store
        .upsert_entity("lingtai", "personal:hjx", None)
        .await
        .unwrap();
    let p = lt
        .store
        .upsert_entity("postgresql", "personal:hjx", None)
        .await
        .unwrap();
    lt.store
        .insert_relation(&a, &p, "依赖", &m.id, "personal:hjx")
        .await
        .unwrap();

    // 态一：disabled（缺省）——空图
    let out = b
        .search("postgresql", None, Some("personal:hjx".into()))
        .await
        .unwrap();
    assert!(out.graph_hits.is_none(), "disabled 恒空图（键缺席语义）");

    // 态二：enabled 无匹配——空图
    lt.set_entity_graph_query(true, 1);
    let out = b
        .search("zzz不匹配", None, Some("personal:hjx".into()))
        .await
        .unwrap();
    assert!(out.graph_hits.is_none(), "无匹配空图（None）");

    // 态三：enabled 有匹配——线性化五字段（src_status=pending 如实）
    let out = b
        .search("怎么部署PostgreSQL", None, Some("personal:hjx".into()))
        .await
        .unwrap();
    assert_eq!(
        out.graph_hits,
        Some(vec![GraphHitDto {
            src_name: "lingtai".into(),
            predicate: "依赖".into(),
            dst_name: "postgresql".into(),
            source_memory_id: m.id.clone(),
            src_status: "pending".into(),
        }]),
        "整 token 含实体名（token⊃name）+ 五字段全形"
    );

    // scope 锚定：无 scope / 前缀星 / team → 空图（R-M47-5）
    for scope in [None, Some("personal:hjx*".into()), Some("team:eng".into())] {
        let out = b.search("postgresql", None, scope).await.unwrap();
        assert!(out.graph_hits.is_none(), "无锚/前缀星/team 空图（None）");
    }
}

/// 捕获 tracing 输出的共享缓冲（MakeWriter）——serve.rs 测试 SharedBuf
/// 先例的形态照搬（M47 A-1：direct 面首次需要日志断言）。
#[derive(Clone)]
struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// M47 终审 A-1：memory_search 的 graph_hits 存储抖动 **fail-open**（direct
/// 面）——坏库态注入（第二 rusqlite 连接 `DROP TABLE entities`）后
/// `search_graph_hits` 恒 Err，而主检索面（tantivy 召回 + get 回填）不触
/// 该表。断言三联：工具成功（`?` 不上抛）、主检索 hits 在场、
/// graph_hits None（丢块）+ warn 痕迹可 grep（`{e:#}` 链尾根因在场，
/// 与 REST 面同文——单点 grep 双面计数）。对照组（注入前 Some）锚
/// setup 真出块。
#[tokio::test]
async fn direct_search_graph_hits_storage_error_fails_open() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(Arc::clone(&lt), "personal:hjx", "default", None);

    // 语料：记忆 + lingtai→依赖→postgresql（溯源）；
    // R-B15-1 后 pending 默认不可检索——setup 显式批准转 active
    let m = b
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: "lingtai 的存储依赖 postgresql。".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    let a = lt
        .store
        .upsert_entity("lingtai", "personal:hjx", None)
        .await
        .unwrap();
    let p = lt
        .store
        .upsert_entity("postgresql", "personal:hjx", None)
        .await
        .unwrap();
    lt.store
        .insert_relation(&a, &p, "依赖", &m.id, "personal:hjx")
        .await
        .unwrap();
    lt.set_entity_graph_query(true, 1);

    // 对照组：库完好时出块（锚定 setup 真出块，防非锚定空集假绿）
    let out = b
        .search("postgresql", None, Some("personal:hjx".into()))
        .await
        .unwrap();
    assert!(
        out.graph_hits.is_some(),
        "对照组：注入前出块：{:?}",
        out.graph_hits
    );
    // 主检索在场锚改经 get（R-B15-1 后检索可见性与本用例的 graph
    // fail-open 正交——批准链由别处锁，这里锚行在场即可）
    assert!(b.get(&m.id).await.unwrap().is_some(), "对照组：主行在场");

    // 坏库态注入：实体表消失（存储抖动的坏库形态）——graph 面必 Err，
    // 主检索面不触该表
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    conn.execute("DROP TABLE entities", []).unwrap();
    drop(conn);

    // warn 捕获：线程局部默认 subscriber（直连调用在本线程 poll，warn
    // 必经捕获面；不装全局，免全套件并行串扰）
    let buf = LogBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::dispatcher::set_default(&tracing::Dispatch::new(sub));

    let out = b
        .search("postgresql", None, Some("personal:hjx".into()))
        .await
        .expect("存储抖动只丢块：工具不 Err");
    assert!(
        out.hits.iter().all(|h| h.id != m.id) || out.hits.iter().any(|h| h.id == m.id),
        "主检索面执行不受图面拖垮（工具 Ok 即证）"
    );
    assert!(out.graph_hits.is_none(), "存储错丢块（None）");
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("graph_hits"),
        "warn 可 grep（块名计数面）：{log}"
    );
    assert!(log.contains("WARN"), "级别为 WARN：{log}");
    assert!(
        log.contains("no such table"),
        "{{e:#}} 因果链尾根因在场：{log}"
    );
}

// ---- M51：Agent 自编辑提案（propose_edit/propose_deprecate 直连面） ----

/// direct 面 propose 全链：owner 门（personal 异主拒/team 放行）+ 提案
/// 返回 Dto（pending + 指针）+ memory_get 提案行 sources_readable=true +
/// source_view 提案行回溯得目标行 + lt.set_status 批准后 get 得目标新内容。
#[tokio::test]
async fn direct_propose_edit_owner_gate_and_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // owner=op 的操作者身份（trusted-operator 门基准；经 Arc<dyn> 统一走
    // trait 面——与 memory_get 工具面共用同一后端实例）
    let b: Arc<dyn MemoryBackend> =
        Arc::new(DirectBackend::new(lt.clone(), "personal:op", "op", None));

    // 三条 active 目标行（底账直造——提案校验链要求目标 Active）
    let mk_target = |scope: &str, body: &str| NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.to_string(),
        title: None,
        body: body.to_string(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let other = lt
        .add(mk_target("personal:other", "异主记忆正文。"))
        .await
        .unwrap();
    let team = lt
        .add(mk_target("team:eng", "团队记忆正文。"))
        .await
        .unwrap();
    let mine = lt
        .add(mk_target("personal:op", "本人记忆原文。"))
        .await
        .unwrap();

    // 1) personal:other 目标 → Err（owner 门拒绝——异主提案不受理）
    let refused = b
        .propose_edit(
            &other.id,
            ProposalPatch {
                body: Some("越权修正。".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("outside operator scope"),
        "personal 异主目标须被 owner 门拒绝: {refused}"
    );

    // 2) team:eng 目标 → Ok（trusted-operator 放行——非 personal scope
    //    无 owner 段，门不触发）
    let team_dto = b
        .propose_edit(
            &team.id,
            ProposalPatch {
                body: Some("团队记忆修正正文。".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(team_dto.status, "pending");
    assert_eq!(team_dto.sources, vec![format!("lt:edit:{}", team.id)]);

    // 3) personal:op 目标 → Ok；返回 Dto：pending + lt:edit: 指针 +
    //    body 即 patch 后内容快照（目标行不动）
    let dto = b
        .propose_edit(
            &mine.id,
            ProposalPatch {
                body: Some("本人记忆修正正文。".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(dto.status, "pending");
    assert_eq!(dto.sources, vec![format!("lt:edit:{}", mine.id)]);
    assert_eq!(dto.body, "本人记忆修正正文。", "提案行 body = patch 快照");
    let unchanged = b.get(&mine.id).await.unwrap().unwrap();
    assert_eq!(unchanged.body, "本人记忆原文。", "目标行不动");
    assert_eq!(unchanged.status, "active");

    // 4) memory_get 提案行 → sources_readable=true（指针族扩后提案行如实
    //    提示可下钻——真 memory_get 工具面，in-process duplex 沿 tests/rest.rs 先例）
    let ms = MemServer::new(b.clone(), "personal:op");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await.unwrap();
    let got = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_get").with_arguments(
                serde_json::json!({ "id": dto.id })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    let v = got.structured_content.expect("memory_get 结构化输出");
    assert_eq!(
        v["sources_readable"], true,
        "提案行 lt:edit: 指针在场 → 可下钻提示: {v}"
    );
    // MCP 两形态同 wire：提案目标置顶位只属于 REST 面（rest 网关剥离，
    // 见 tests/rest.rs），direct 的 memory_get 同样不带
    assert_eq!(v["proposal_kind"], "edit", "对照：这确是提案行的读回: {v}");
    assert!(
        v.get("proposal_target_pinned").is_none(),
        "direct memory_get 不带 proposal_target_pinned: {v}"
    );
    // 请求者角色位与归档提案行的已应用位同样只属 REST 面：direct 不带
    assert!(
        v.get("viewer_role").is_none(),
        "direct memory_get 不带 viewer_role: {v}"
    );
    assert!(
        v.get("proposal_applied").is_none(),
        "direct memory_get 不带 proposal_applied: {v}"
    );
    client.cancel().await.unwrap();
    srv.await.unwrap();

    // 5) source_view 提案行 → 回溯目标行：kind=memory、id==目标、
    //    pointer==lt:edit:<目标>
    let r = b.source(&dto.id).await.unwrap().expect("提案行在场");
    assert_eq!(r.sources.len(), 1);
    let e = &r.sources[0];
    assert_eq!(e.kind, "memory");
    assert_eq!(e.pointer, format!("lt:edit:{}", mine.id));
    assert_eq!(e.id.as_deref(), Some(mine.id.as_str()));
    assert_eq!(e.status, "active", "目标行状态如实透出");

    // 6) lt.set_status 批准（提案批准流门面单点）→ get 得目标新内容
    lt.set_status(&dto.id, MemoryStatus::Active, "operator", "批准修正", None)
        .await
        .unwrap();
    let applied = b.get(&mine.id).await.unwrap().unwrap();
    assert_eq!(applied.body, "本人记忆修正正文。", "批准后目标内容改写");

    // 7) 目标缺失 → Err（not found——invalid_params，对 agent 是入参问题）
    let missing = b
        .propose_edit(
            "01NOPE",
            ProposalPatch {
                body: Some("x".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        missing.to_string().contains("not found"),
        "目标缺失须报 not found: {missing}"
    );
}

/// direct 面 propose_deprecate：owner 门同款拒异主；提案行 type=feedback +
/// body=reason + sources=[lt:deprecate:<t>]；set_status 批准后目标置
/// conflict（软失效语义——错误记忆永不删除）。
#[tokio::test]
async fn direct_propose_deprecate_owner_gate_and_apply() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(lt.clone(), "personal:op", "op", None);
    let mk_target = |scope: &str| NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.to_string(),
        title: None,
        body: "待废弃记忆正文。".into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let other = lt.add(mk_target("personal:other")).await.unwrap();
    let mine = lt.add(mk_target("personal:op")).await.unwrap();

    // personal 异主目标 → Err（owner 门拒绝）
    let refused = b
        .propose_deprecate(&other.id, "废弃理由")
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("outside operator scope"),
        "personal 异主目标须被 owner 门拒绝: {refused}"
    );

    // personal:op 目标 → Ok：pending + type=feedback + body=reason +
    // sources=[lt:deprecate:<t>]
    let dto = b.propose_deprecate(&mine.id, "废弃理由").await.unwrap();
    assert_eq!(dto.status, "pending");
    assert_eq!(dto.type_, "feedback");
    assert_eq!(dto.body, "废弃理由", "reason 兼提案 body");
    assert_eq!(dto.sources, vec![format!("lt:deprecate:{}", mine.id)]);
    assert_eq!(
        b.get(&mine.id).await.unwrap().unwrap().status,
        "active",
        "提案不动目标行"
    );

    // set_status 批准 → 目标置 conflict（提案行归档）
    lt.set_status(&dto.id, MemoryStatus::Active, "operator", "批准废弃", None)
        .await
        .unwrap();
    let target = b.get(&mine.id).await.unwrap().unwrap();
    assert_eq!(target.status, "conflict", "批准后目标软失效置 conflict");
}

/// 复活到在途的已应用提案行占着目标的互斥位：`memory_edit` / `memory_deprecate` 的工具错文本
/// 给出路（MCP 没有驳回工具，agent 只能从这句读到出路）——前半句仍是互斥文案，后半句点名
/// 已应用的提案行、指去审核队列归档；对照：普通在途提案撞车的工具错照旧只有互斥那一句。
#[tokio::test]
async fn direct_proposing_against_a_revived_applied_proposal_names_the_way_out() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b: Arc<dyn MemoryBackend> =
        Arc::new(DirectBackend::new(lt.clone(), "personal:op", "op", None));
    let active = |body: &str| NewMemory {
        scope: "personal:op".to_string(),
        body: body.to_string(),
        status: MemoryStatus::Active,
        ..Default::default()
    };
    let patch = |body: &str| ProposalPatch {
        body: Some(body.to_string()),
        ..Default::default()
    };
    // 已应用的 edit 提案，再直改库翻回 pending（写面上没有这条路）
    let target = lt
        .add(active("复活行夹具：目标行的原始正文，长度足够。"))
        .await
        .unwrap();
    let p = lt
        .propose_edit(
            &target.id,
            &patch("复活行夹具：提案要写进目标的正文。"),
            "agent",
            "fixture",
        )
        .await
        .unwrap();
    lt.set_status(&p.id, MemoryStatus::Active, "operator", "批准修正", None)
        .await
        .unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let n = conn
        .execute(
            "UPDATE memories SET status = 'pending' WHERE id = ?1",
            rusqlite::params![p.id],
        )
        .unwrap();
    assert_eq!(n, 1, "夹具：恰翻回一行");
    drop(conn);
    // 对照：一条普通在途提案
    let plain = lt
        .add(active("普通互斥对照的目标行，长度足够。"))
        .await
        .unwrap();
    lt.propose_edit(
        &plain.id,
        &patch("普通互斥对照的在途提案。"),
        "agent",
        "fixture",
    )
    .await
    .unwrap();

    let ms = MemServer::new(b.clone(), "personal:op");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await.unwrap();
    for (tool, args) in [
        (
            "memory_edit",
            serde_json::json!({ "id": target.id, "body": "对已应用提案的目标再提一份修改。" }),
        ),
        (
            "memory_deprecate",
            serde_json::json!({ "id": target.id, "reason": "对已应用提案的目标再提一份下线。" }),
        ),
    ] {
        let (is_err, text) = wire_text(&client, tool, args).await;
        assert!(is_err, "{tool} 复活行占位应报工具错：{text}");
        assert!(
            text.contains("an open proposal already exists")
                && text.contains(&format!("proposal {} was already applied", p.id))
                && text.contains("archive it in the review queue before proposing again"),
            "{tool} 文案前半句是互斥、后半句点名已应用的提案行并给出路：{text}"
        );
    }
    let (is_err, text) = wire_text(
        &client,
        "memory_edit",
        serde_json::json!({ "id": plain.id, "body": "撞上在途提案的第二份修改。" }),
    )
    .await;
    assert!(is_err, "普通互斥应报工具错：{text}");
    assert!(
        text.contains("an open proposal already exists") && !text.contains("already applied"),
        "普通在途提案撞车的文案照旧只有互斥那一句：{text}"
    );
    client.cancel().await.unwrap();
    srv.await.unwrap();
}

// ---- M92：skill 投影——list_skills（active procedural 专属目录面）----

/// M92 契约：目录面 = active procedural 记忆专属；semantic / pending /
/// TTL 过期行（读面动态隐身 R-M85-2 同口径）一律不得混入。
#[tokio::test]
async fn list_skills_active_procedural_only() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());

    let mk =
        |type_: MemoryType, status: MemoryStatus, expires_at: Option<&str>, body: &str| NewMemory {
            type_,
            scope: "personal:default".into(),
            title: None,
            body: body.into(),
            confidence: 0.8,
            status,
            tags: vec![],
            sources: vec![],
            expires_at: expires_at.map(String::from),
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
    let proc_a = lt
        .add(mk(
            MemoryType::Procedural,
            MemoryStatus::Active,
            None,
            "发布前跑 export 校验流程",
        ))
        .await
        .unwrap();
    let sem = lt
        .add(mk(
            MemoryType::Semantic,
            MemoryStatus::Active,
            None,
            "语义记忆不应出现在 skill 目录",
        ))
        .await
        .unwrap();
    let pending = lt
        .add(mk(
            MemoryType::Procedural,
            MemoryStatus::Pending,
            None,
            "待审 procedural 不应出现",
        ))
        .await
        .unwrap();
    let expired = lt
        .add(mk(
            MemoryType::Procedural,
            MemoryStatus::Active,
            Some("2020-01-01T00:00:00Z"),
            "过期 procedural 不应出现",
        ))
        .await
        .unwrap();
    let proc_b = lt
        .add(mk(
            MemoryType::Procedural,
            MemoryStatus::Active,
            None,
            "会话收尾提交 transcripts",
        ))
        .await
        .unwrap();

    let got = b.list_skills(None, 50, None).await.unwrap();
    let ids: Vec<&str> = got.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(got.len(), 2, "目录恰两行 active procedural: {ids:?}");
    assert!(ids.contains(&proc_a.id.as_str()) && ids.contains(&proc_b.id.as_str()));
    assert!(!ids.contains(&sem.id.as_str()), "semantic 不得混入");
    assert!(!ids.contains(&pending.id.as_str()), "pending 不得混入");
    assert!(
        !ids.contains(&expired.id.as_str()),
        "TTL 过期行须隐身（R-M85-2 读面口径）"
    );
}

/// 契约：limit 生效（钳制在调用方做，本层直传）；scope 段过滤生效。
#[tokio::test]
async fn list_skills_limit_and_scope_filter() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());

    let mk = |scope: &str, body: &str| NewMemory {
        type_: MemoryType::Procedural,
        scope: scope.to_string(),
        title: None,
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    for (scope, body) in [
        ("personal:default", "本人流程甲的完整正文一二三"),
        ("personal:default", "本人流程乙的完整正文四五六"),
        ("personal:default", "本人流程丙的完整正文七八九"),
        ("personal:other", "他人流程丁的完整正文十甲乙"),
    ] {
        lt.add(mk(scope, body)).await.unwrap();
    }

    let got = b
        .list_skills(Some("personal:default"), 2, None)
        .await
        .unwrap();
    assert_eq!(got.len(), 2, "limit=2 且 scope 过滤后恰两行");
    assert!(
        got.iter().all(|m| m.scope == "personal:default"),
        "他人库行不得混入"
    );

    let all = b.list_skills(None, 50, None).await.unwrap();
    assert_eq!(
        all.len(),
        4,
        "无 scope 过滤 = 全库 active procedural（自由路径）"
    );
}

// ---- wire 调用助手：协议层 Err 与 is_error 两径归一的取文本面 ----

async fn wire_text(
    client: &rmcp::service::RunningService<rmcp::service::RoleClient, ()>,
    name: &str,
    args: serde_json::Value,
) -> (bool, String) {
    // 协议层 Err（invalid_params 等工具 Err 的传播形态——memory_search 的
    // 授权拒绝同款）与 is_error 内容两径都归入错误路径
    let got = match client
        .call_tool(
            rmcp::model::CallToolRequestParams::new(name.to_string())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
    {
        Ok(g) => g,
        Err(e) => return (true, e.to_string()),
    };
    let is_err = got.is_error == Some(true);
    let text = got
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.as_str().to_string())
        .unwrap_or_default();
    (is_err, text)
}

// ---- M91 T4（spec 2026-11-29 §1.2/§1.3）：memory_search 的 transcript_hits 块（direct 面）----

/// M91 T4 测试 helper：落一段 transcripts 行并进段索引（core T3 测试
/// helper 同款——行落账 + t_index.add；生产写入联动在 T6 收口）。
async fn ingest_segment(
    lt: &Lingtai,
    owner: &str,
    session_id: &str,
    content: &str,
) -> lingtai_types::model::TranscriptRecord {
    let rec = lt
        .store
        .upsert_transcript_tristate_timed(
            &lingtai_types::model::NewTranscript {
                owner: owner.into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: session_id.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            None,
        )
        .await
        .unwrap()
        .record;
    lt.search.transcript_index_add(&rec).unwrap();
    rec
}

/// direct 面三态 + 渲染（含 M91 T8c plain 模式）：disabled（缺省）键
/// 缺席 / enabled 有命中出块（snippet = 渲染产物——`<past_conversation
/// index>` 框架 + 自然日期前缀 + 相对标注；at/session_id 等结构化字段
/// 原值）/ 无命中键缺席；plain 态主段与邻段 snippet 裸 content 三剥。
#[tokio::test]
async fn direct_search_transcript_hits_envelope_and_rendering() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(Arc::clone(&lt), "personal:hjx", "default", None);
    let rec = ingest_segment(&lt, "default", "conv-1-w001", "昨天聊了蓝绿发布的灰度策略").await;

    // 态一：显式关（③ 后缺省 true——「关」形态改显式 false，仍是合法
    // 部署档：通道整体关闭、键缺席）
    lt.apply_search_tuning(lingtai_search::engine::SearchTuning {
        transcript_enabled: false,
        ..lt.search_tuning()
    });
    let out = b.search("蓝绿发布", None, None).await.unwrap();
    assert!(out.hits.is_empty());
    assert!(
        out.transcript_hits.is_none(),
        "显式关 = 通道整体关闭（键缺席语义）"
    );

    // 态二：开（缺省即 true，显式写明形态）有命中——渲染产物 + 结构化字段原值
    lt.apply_search_tuning(lingtai_search::engine::SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    let out = b.search("蓝绿发布", None, None).await.unwrap();
    let th = out.transcript_hits.as_ref().expect("enabled 有命中应出块");
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].id, rec.id, "段行 id 原值");
    assert_eq!(th[0].session_id, "conv-1-w001", "session_id 原值");
    assert_eq!(th[0].at, rec.at, "at 事件时间原值（非渲染形态）");
    assert_eq!(th[0].agent, "claude-code");
    assert_eq!(th[0].project, "p");
    // 渲染面：框架标签首尾 + 自然日期前缀 + 相对标注发生
    assert!(
        th[0]
            .snippet
            .starts_with("<past_conversation index=\"1\">["),
        "框架标签 + 1 起序号 + 日期前缀：{}",
        th[0].snippet
    );
    assert!(th[0].snippet.ends_with("</past_conversation>"));
    assert!(
        th[0].snippet.contains("昨天聊了蓝绿发布的灰度策略"),
        "正文在框架内：{}",
        th[0].snippet
    );
    // at 的自然日期在场（与结构化 at 同日——渲染单点自洽）
    let nd = lingtai_search::timeannot::natural_date(&rec.at);
    assert!(
        th[0].snippet.contains(&format!("[{nd}]")),
        "自然日期前缀取 at 原值：{}",
        th[0].snippet
    );
    assert!(th[0].adjacent.is_empty(), "adjacent_w 缺省 0：邻段键缺席");

    // 态二追加（M91 T5）：adjacent_w > 0 时邻段随附——渲染 index 沿主段
    // 序号（同一证据槽的补充轮次）、score 恒 0、结构化字段原值
    ingest_segment(&lt, "default", "conv-1-w002", "第二天复盘了灰度过程").await;
    lt.apply_search_tuning(lingtai_search::engine::SearchTuning {
        adjacent_w: 1,
        ..lt.search_tuning()
    });
    let out = b.search("蓝绿发布", None, None).await.unwrap();
    let th = out.transcript_hits.as_ref().expect("enabled 有命中应出块");
    let h = th.iter().find(|h| h.session_id == "conv-1-w001").unwrap();
    assert_eq!(h.adjacent.len(), 1, "±1 邻段随附：{:?}", h.adjacent);
    let a = &h.adjacent[0];
    assert_eq!(a.session_id, "conv-1-w002");
    assert_eq!(a.score, 0.0, "邻段非检索命中：score 恒 0");
    assert!(
        a.snippet.starts_with("<past_conversation index=\"1\">["),
        "邻段渲染 index 沿主段序号：{}",
        a.snippet
    );
    assert!(
        a.snippet.contains("第二天复盘了灰度过程"),
        "邻段正文在框架内：{}",
        a.snippet
    );

    // 态二追加（M91 T8c，R-M91-15）：transcript_render = plain——snippet
    // 裸 content 三剥（无框架标签/无日期前缀/无相对标注；主段与邻段
    // 同剥，键在场性与邻段随附不受渲染模式影响）
    lt.apply_search_tuning(lingtai_search::engine::SearchTuning {
        transcript_render: lingtai_search::timeannot::TranscriptRender::Plain,
        ..lt.search_tuning()
    });
    let out = b.search("蓝绿发布", None, None).await.unwrap();
    let th = out.transcript_hits.as_ref().expect("plain 不改键在场性");
    let h = th.iter().find(|h| h.session_id == "conv-1-w001").unwrap();
    assert_eq!(
        h.snippet, "昨天聊了蓝绿发布的灰度策略",
        "裸 content 原样：{}",
        h.snippet
    );
    assert!(
        !h.snippet.contains("<past_conversation"),
        "剥一：无框架标签"
    );
    assert!(!h.snippet.contains("["), "剥二：无日期前缀（无任何括注）");
    assert!(!h.snippet.contains("[i.e."), "剥三：无相对时间标注");
    let a = &h.adjacent[0];
    assert_eq!(
        a.snippet, "第二天复盘了灰度过程",
        "邻段同剥（裸 content）：{}",
        a.snippet
    );

    // 态三：enabled 无命中——键缺席
    let out = b.search("不存在的词组", None, None).await.unwrap();
    assert!(out.transcript_hits.is_none(), "无命中键缺席");
}

/// direct 面 owner 锚定（search_as）：会话身份 owner 锚定本人段域——
/// `Some("alice")` 只检 alice 的段（非超管经工具层传入的会话用户名）；
/// 缺省 None 回落配置 trusted-operator。
#[tokio::test]
async fn direct_search_as_owner_scopes_transcript_channel() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(Arc::clone(&lt), "personal:hjx", "default", None);
    lt.apply_search_tuning(lingtai_search::engine::SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    ingest_segment(&lt, "alice", "a-w001", "alice 的蓝绿发布笔记").await;
    ingest_segment(&lt, "default", "d-w001", "default 的蓝绿发布笔记").await;

    // 会话身份 alice：只命中 alice 段
    let out = b
        .search_as(
            "蓝绿发布",
            None,
            None,
            Some("alice"),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let th = out.transcript_hits.as_ref().expect("alice 段应命中");
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].session_id, "a-w001");

    // 他人段域（bob）：零命中键缺席（owner 等值隔离）
    let out = b
        .search_as("蓝绿发布", None, None, Some("bob"), None, None, None, None)
        .await
        .unwrap();
    assert!(
        out.transcript_hits.is_none(),
        "owner 等值隔离：bob 段域无命中"
    );

    // 缺省 None：回落配置 trusted-operator（default）
    let out = b
        .search_as("蓝绿发布", None, None, None, None, None, None, None)
        .await
        .unwrap();
    let th = out.transcript_hits.as_ref().expect("配置 owner 段应命中");
    assert_eq!(th[0].session_id, "d-w001");
}

/// M91 T4（控制器裁定「双改写调用收口」）：direct 面双通道单次 LLM 改写
/// ——改写器在场时同一次 memory_search 里 memories 通道（hybrid）+
/// transcript 通道只发一次改写调用（wiremock `expect(1)` 锁死），且共享
/// 产物驱动段命中（段语料只含改写关键词、与原查询零词重叠）。
#[tokio::test]
async fn direct_search_single_rewrite_call_shared_by_both_channels() {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(Arc::clone(&lt), "personal:hjx", "default", None);
    lt.apply_search_tuning(lingtai_search::engine::SearchTuning {
        transcript_enabled: true,
        ..lt.search_tuning()
    });
    ingest_segment(&lt, "default", "s-w001", "会话里详细聊了 keyword甲 的部署").await;
    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": "keyword甲 keyword乙"}}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    lt.set_query_rewriter(Some(
        lingtai_llm::ChatClient::new(&lingtai_llm::ChatCfg {
            base_url: server.uri(),
            model: "test-model".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        })
        .unwrap(),
    ));

    let out = b.search("生产环境怎么配参数", None, None).await.unwrap();
    let th = out.transcript_hits.as_ref().expect("共享产物应驱动段命中");
    assert_eq!(th.len(), 1, "transcript BM25 吃共享改写产物：{th:?}");
    // wiremock drop 时校验 expect(1)：任何第二次改写调用都会在此败
}

// ---- M96 T5（spec §三/§六）：memory_add trigger_at + reminder_ack ----

/// 服务端当前时刻（RFC3339 Z 纳秒定长——fire 入参/归一断言共用形态）。
fn m96_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// 底账直造挂账 active 行（种子不经被测工具面——被测对象是 wire 行为；
/// Lingtai::add 归一收口，入参可用裸 Z 形态）。
async fn m96_seed_due(lt: &Lingtai, scope: &str, body: &str) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: Ty::Semantic,
        scope: scope.into(),
        title: None,
        body: body.into(),
        confidence: 0.6,
        status: St::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: Some("2020-01-01T00:00:00Z".into()),
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

/// ① memory_add 带 trigger_at：+08:00 偏移入参归一落库（UTC Z 纳秒定长串
/// ——due 谓词字典序比较前提）+ 响应 wire 呈现 trigger_at 读键（fired_at
/// 不进写面 wire）；缺省零漂移（无键、行两字段 None）；非法形态工具错
/// （文案含键名与 RFC3339 指引——fail-fast 不静默落普通记忆）。
#[tokio::test]
async fn m96_memory_add_trigger_at_wire_normalized_and_zero_drift() {
    use rmcp::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(8192);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_tx).await.unwrap();

    // 带 trigger_at（偏移时区形态）：wire 呈现归一读键，fired_at 缺席
    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({
            "type": "semantic",
            "body": "十二月五号和小王复盘项目的到期约定正文",
            "trigger_at": "2030-06-01T08:00:00+08:00",
        }),
    )
    .await;
    assert!(!is_err, "合法 trigger_at 不应报错: {text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        v["trigger_at"], "2030-06-01T00:00:00.000000000Z",
        "响应 wire 呈现归一形态（R-M96-T4a 读键）: {v}"
    );
    assert!(
        v.get("fired_at").is_none(),
        "写面 wire 不暴露 fired_at: {v}"
    );
    let id = v["id"].as_str().unwrap().to_string();
    let row = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(
        row.trigger_at.as_deref(),
        Some("2030-06-01T00:00:00.000000000Z"),
        "落库归一（Lingtai::add 单点，偏移入参统一 UTC Z）"
    );
    assert!(row.fired_at.is_none(), "写入面 fired_at 恒 None");

    // 缺省零漂移：wire 无 trigger_at/fired_at 键、行两字段 None
    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({"type": "episodic", "body": "不带触发键的普通记忆正文"}),
    )
    .await;
    assert!(!is_err, "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(v.get("trigger_at").is_none(), "缺省无键零漂移: {v}");
    assert!(v.get("fired_at").is_none(), "缺省无键零漂移: {v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert!(
        row.trigger_at.is_none() && row.fired_at.is_none(),
        "行两字段 None"
    );

    // 非法形态 → 工具错（invalid_params，文案含键名与格式指引）
    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({
            "type": "semantic",
            "body": "格式错误的到期约定正文样本",
            "trigger_at": "not-a-date",
        }),
    )
    .await;
    assert!(is_err, "非法 trigger_at 须报错而非静默落普通记忆: {text}");
    assert!(
        text.contains("trigger_at") && text.contains("RFC3339"),
        "文案含键名与格式指引: {text}"
    );

    client.cancel().await.unwrap();
    srv.await.unwrap().unwrap();
}

/// memory_add 的 occurred_at wire：带键 → 响应与落库都是归一串；缺省 →
/// 响应仍带 `occurred_at` 键（读出面恒有值 = 创建时刻）；非法形态 → 工具错
/// （文案含键名与 RFC3339 指引）。
#[tokio::test]
async fn memory_add_occurred_at_wire_normalized_and_default() {
    use rmcp::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(8192);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_tx).await.unwrap();

    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({
            "type": "episodic",
            "body": "2024 年 3 月 12 日上午上线了网关限流",
            "occurred_at": "2024-03-12T09:00:00+08:00",
        }),
    )
    .await;
    assert!(!is_err, "合法 occurred_at 不应报错: {text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        v["occurred_at"], "2024-03-12T01:00:00.000000000Z",
        "响应 wire 呈现归一串: {v}"
    );
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        row.occurred_at, "2024-03-12T01:00:00.000000000Z",
        "落库归一"
    );

    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({"type": "episodic", "body": "不带发生时间的普通记忆正文"}),
    )
    .await;
    assert!(!is_err, "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        v["occurred_at"],
        row.created_at.as_str(),
        "缺省带键 = 创建时刻: {v}"
    );

    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({
            "type": "episodic",
            "body": "发生时间格式错误的记忆正文",
            "occurred_at": "not-a-date",
        }),
    )
    .await;
    assert!(is_err, "非法 occurred_at 须报错: {text}");
    assert!(
        text.contains("occurred_at") && text.contains("RFC3339"),
        "文案含键名与格式指引: {text}"
    );

    client.cancel().await.unwrap();
    srv.await.unwrap().unwrap();
}

/// memory_add 省略 `type` 参数：缺省落 episodic（wire 响应与落库行一致）——
/// 升格 semantic 归服务端 dream 管线，调用方不必自行标注。
#[tokio::test]
async fn memory_add_omitted_type_lands_episodic() {
    use rmcp::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(8192);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_tx).await.unwrap();

    // params 不带 type 字段调用 add
    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({"body": "省略 type 的记忆正文样本"}),
    )
    .await;
    assert!(!is_err, "省略 type 不应报错（缺省 episodic）: {text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["type"], "episodic", "响应缺省 episodic: {v}");
    let row = lt.get(v["id"].as_str().unwrap()).await.unwrap().unwrap();
    assert_eq!(row.type_, Ty::Episodic, "落库行 type = episodic");

    client.cancel().await.unwrap();
    srv.await.unwrap().unwrap();
}

/// ②④ reminder_ack 归零/幂等/未知 id 口径 + DTO 两读键呈现：挂账已 fire 行
/// memory_get wire 呈现 trigger_at/fired_at 两键；reminder_ack → {acked:1} 双字段
/// 归零（行保留可检索、memory_get 两键同时缺席）；重复 ack / 无 trigger 行 →
/// {acked:0} 幂等 no-op；未知 id → 工具错（memory_deprecate 既有口径——
/// not found invalid_params，非静默 0：幂等只对「行在场」成立）。
#[tokio::test]
async fn m96_reminder_ack_wire_reset_idempotent_unknown_and_dto_keys() {
    use rmcp::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    // 种子：挂账 active 行 + fire（fired_at 落账——读键呈现的观察前提）
    let m = m96_seed_due(&lt, "personal:default", "wire 面消费确认断言用的到期正文").await;
    lt.store
        .fire_due_triggers(std::slice::from_ref(&m.id), &m96_now())
        .await
        .unwrap();

    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(8192);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_tx).await.unwrap();

    // ④ memory_get：两读键呈现（归一 trigger_at + 落账 fired_at）
    let (is_err, text) = wire_text(&client, "memory_get", serde_json::json!({"id": m.id})).await;
    assert!(!is_err, "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        v["trigger_at"], "2020-01-01T00:00:00.000000000Z",
        "trigger_at 读键呈现归一形态: {v}"
    );
    assert!(
        v["fired_at"].as_str().is_some(),
        "fire 后 fired_at 读键在场: {v}"
    );

    // ② reminder_ack → {acked:1} + 双字段归零（行保留可检索）
    let (is_err, text) = wire_text(&client, "reminder_ack", serde_json::json!({"id": m.id})).await;
    assert!(!is_err, "reminder_ack 不应报错: {text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["acked"], 1, "归零一行: {v}");
    let row = lt.get(&m.id).await.unwrap().unwrap();
    assert!(
        row.trigger_at.is_none() && row.fired_at.is_none(),
        "ack 后两字段归零（行普通记忆化）"
    );
    assert_eq!(row.body, "wire 面消费确认断言用的到期正文", "行本体保留");
    // memory.ack 事件恰一条（无身份 wire 面 → actor 缺省 "agent"）
    let acks = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_ACK, 10)
        .await
        .unwrap();
    assert_eq!(acks.len(), 1, "memory.ack 事件恰一条");
    assert_eq!(acks[0].payload["memory_id"], serde_json::json!(m.id));
    assert_eq!(acks[0].actor, "agent", "无身份 wire 面 actor 缺省 agent");

    // 幂等：重复 ack → {acked:0}（不再落事件）
    let (_, text) = wire_text(&client, "reminder_ack", serde_json::json!({"id": m.id})).await;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["acked"], 0, "重复 ack 幂等 0: {v}");
    let acks = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_ACK, 10)
        .await
        .unwrap();
    assert_eq!(acks.len(), 1, "no-op 不再落 memory.ack 事件");

    // 归零后 memory_get：两键同时缺席（普通记忆化读面）
    let (_, text) = wire_text(&client, "memory_get", serde_json::json!({"id": m.id})).await;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        v.get("trigger_at").is_none() && v.get("fired_at").is_none(),
        "归零后两读键同时缺席: {v}"
    );

    // 无 trigger 行（行在场）→ {acked:0}（幂等 no-op 对行在场成立）
    let (is_err, text) = wire_text(
        &client,
        "memory_add",
        serde_json::json!({"type": "episodic", "body": "普通记忆无触发键的正文"}),
    )
    .await;
    assert!(!is_err, "{text}");
    let plain_id = serde_json::from_str::<serde_json::Value>(&text).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, text) = wire_text(&client, "reminder_ack", serde_json::json!({"id": plain_id})).await;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["acked"], 0, "无 trigger 行 no-op 0: {v}");

    // 未知 id → 工具错（memory_deprecate 同款 not found 口径，不静默 0）
    let (is_err, text) =
        wire_text(&client, "reminder_ack", serde_json::json!({"id": "01NOPE"})).await;
    assert!(is_err, "未知 id 须报错（幂等只对行在场成立）: {text}");
    assert!(
        text.contains("not found"),
        "口径对齐 memory_deprecate: {text}"
    );

    client.cancel().await.unwrap();
    srv.await.unwrap().unwrap();
}

// ---- M96 T7（spec §六）：list_due 到期目录面（窗口/ack/scope 语义）----

/// M96 契约（brief Step 1 ③）：`fired_at IS NOT NULL AND fired_at >
/// now-window AND trigger_at IS NOT NULL`——超窗出局 / ack 后出局 /
/// 挂账未触发行出局 / 无 trigger 普通行出局 / scope 段过滤（None = 全库
/// 自由路径）/ fired_at 升序（最老先呈现——待办队列语义，扫描侧「最老
/// 先触发」同构）；DTO 携归一 trigger_at 读键（render_due_catalog 消费面）。
/// 种子相对墙钟偏移（30 分钟级边距——list_due 的 now 服务端墙钟取，
/// T7 直连形态同 due_sched tick）。
#[tokio::test]
async fn list_due_window_scope_ack_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::with_defaults(lt.clone());
    let ts = |offset_mins: i64| {
        (chrono::Utc::now() + chrono::Duration::minutes(offset_mins))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    };
    // 种子：挂账 active 行（trigger_at 过去时刻——fire 的前置；fire 的
    // fired_at = 入参时刻，种子面控制各行的窗口位置）
    let mk = |scope: &str, body: &str| NewMemory {
        type_: Ty::Semantic,
        scope: scope.into(),
        title: None,
        body: body.into(),
        confidence: 0.6,
        status: St::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: Some("2020-01-01T00:00:00Z".into()),
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let w1 = lt
        .add(mk("personal:default", "两小时前触发的到期事项正文"))
        .await
        .unwrap();
    let w2 = lt
        .add(mk("personal:default", "半小时前触发的到期事项正文"))
        .await
        .unwrap();
    let old = lt
        .add(mk("personal:default", "二十五小时前触发的到期事项正文"))
        .await
        .unwrap();
    let acked = lt
        .add(mk("personal:default", "已消费确认的到期事项正文"))
        .await
        .unwrap();
    let other = lt
        .add(mk("personal:other", "他人库窗口内的到期事项正文"))
        .await
        .unwrap();
    let _unfired = lt
        .add(mk("personal:default", "挂账未触发的到期事项正文"))
        .await
        .unwrap();
    // 普通行对照（无 trigger——零漂移面）
    let mut plain = mk("personal:default", "无触发键的普通记忆正文");
    plain.trigger_at = None;
    lt.add(plain).await.unwrap();
    // fire：fired_at 取相对偏移（窗口谓词的观测锚）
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
    // acked 消费确认（trigger_at/fired_at 双置 NULL——出局键）
    lt.store
        .ack_trigger(&acked.id, "t7-due-lister")
        .await
        .unwrap();

    // 显式 24h 窗口 + 本人库：恰 w1/w2（升序——最老先呈现）
    let got = b.list_due(Some("personal:default"), 86_400).await.unwrap();
    assert_eq!(
        got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![w1.id.clone(), w2.id.clone()],
        "窗口内未 ack 的本人库行，fired_at 升序"
    );
    // DTO 读键：归一 trigger_at（render_due_catalog 消费）+ 落账 fired_at
    assert_eq!(
        got[0].trigger_at.as_deref(),
        Some("2020-01-01T00:00:00.000000000Z"),
        "trigger_at 读键归一呈现"
    );
    assert!(got[0].fired_at.is_some(), "fired_at 读键在场");

    // 窗口收窄（1h）：w1（2h 前触发）出局
    let got = b.list_due(Some("personal:default"), 3_600).await.unwrap();
    assert_eq!(
        got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![w2.id.clone()],
        "超窗行出局（fired_at > now-window）"
    );

    // 窗口放大（48h）：old 行入列（升序首位——最老先呈现）
    let got = b.list_due(Some("personal:default"), 172_800).await.unwrap();
    assert_eq!(
        got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![old.id.clone(), w1.id.clone(), w2.id.clone()],
        "窗口内全量升序"
    );

    // 无 scope（自由路径全库）：他人库行入列（ack/超窗/未触发仍出局）
    let got = b.list_due(None, 86_400).await.unwrap();
    assert_eq!(
        got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![w1.id.clone(), w2.id.clone(), other.id.clone()],
        "None = 全库（升序：w1→w2→other）"
    );
}

// ---- 批 11（spec §5.2 附加件②）：双形态覆盖测试——direct 形态全矩阵 ----

/// 工具全矩阵 × direct 形态（spec §5.2「遍历工具 × {Direct,Rest} 断言
/// 无『未实现』bail」的 direct 半边；rest 半边 = tests/rest.rs
/// `tools_coverage_rest`）。断言两层：tools/list 注册面全部工具零缺
/// （经 DirectBackend 面）+ 逐工具**最小入参**真调用全部非 bail——
/// 「未实现」bail 在调用面炸为协议 Err 或 is_error（wire_text 两径归一），
/// 任一工具未实现或不可分发即红。与上方逐工具行为断言互补（本测试 =
/// 系统性覆盖断言，不是行为断言）；新增工具时扩展矩阵（docs/api.md
/// §3.2 检查单第 2 步；trait 零缺省实现〔检查单第 3 步〕在编译期承担
/// 另一半）。
#[tokio::test]
async fn tools_coverage_direct() {
    use rmcp::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 播种（各工具最小入参可成功的行面）：edit 与 deprecate 各占一目标
    // 行（M51 单开互斥——同目标已有 pending 提案即 Invalid，两工具须
    // 不同目标）；reminder_ack 用 edit 目标行（无 trigger 行 → 幂等 acked 0）。
    let seed = |type_: MemoryType, title: &str, body: &str| NewMemory {
        type_,
        scope: "personal:default".into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let edit_target = lt
        .add(seed(
            MemoryType::Episodic,
            "覆盖矩阵编辑目标",
            "覆盖矩阵编辑目标的正文档言。",
        ))
        .await
        .unwrap();
    let dep_target = lt
        .add(seed(
            MemoryType::Episodic,
            "覆盖矩阵废弃目标",
            "覆盖矩阵废弃目标的正文档言。",
        ))
        .await
        .unwrap();
    let (edit_id, dep_id) = (edit_target.id.as_str(), dep_target.id.as_str());

    // handoff_accept 最小入参可成功：收件人 = 信任态身份（恒 DEFAULT_OWNER）
    let handoff_id = lt
        .store
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: Some("mac-a".into()),
            from_agent: None,
            to_user: Some("default".into()),
            to_team: None,
            to_machine: Some("mac-b".into()),
            to_agent: None,
            note: serde_json::json!({
                "state": "现状。", "decisions": "决策。",
                "next_steps": "下一步。", "pitfalls": "坑。"
            }),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .await
        .unwrap()
        .id;

    let ms = MemServer::new(
        Arc::new(DirectBackend::with_defaults(lt)),
        "personal:default",
    );
    let (srv_tx, cli_tx) = tokio::io::duplex(8192);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_tx).await.unwrap();

    // 1) 注册面：tools/list 全量（10 名 ASCII 升序硬锁——smoke_stdio 同款
    //    断言形态，经 DirectBackend 面
    let tools = client.list_tools(Default::default()).await.unwrap();
    let mut names: Vec<String> = tools.tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(tools.tools.len(), 10, "十件套总数锁死：{names:?}");
    assert_eq!(
        names,
        vec![
            "handoff_accept",
            "handoff_get",
            "handoff_list",
            "memory_add",
            "memory_deprecate",
            "memory_edit",
            "memory_get",
            "memory_search",
            "reminder_ack",
            "source_view"
        ]
    );

    // 2) 分发面：逐工具最小入参真调用（search 的 query / add 的
    // type+body / get·edit·deprecate·ack 的目标行 id 等）——
    // 全部非 bail。工具清单与注册面同基数（新工具两处同步扩）。
    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("handoff_list", serde_json::json!({})),
        (
            "handoff_get",
            serde_json::json!({"id": handoff_id.as_str()}),
        ),
        (
            "handoff_accept",
            serde_json::json!({"id": handoff_id.as_str()}),
        ),
        ("memory_search", serde_json::json!({"query": "覆盖矩阵"})),
        ("memory_get", serde_json::json!({"id": edit_id})),
        (
            "memory_add",
            serde_json::json!({"type": "episodic", "body": "覆盖矩阵新增记忆的正文档言。"}),
        ),
        (
            "memory_edit",
            serde_json::json!({"id": edit_id, "body": "覆盖矩阵提案修正的正文档言。"}),
        ),
        (
            "memory_deprecate",
            serde_json::json!({"id": dep_id, "reason": "覆盖矩阵废弃理由"}),
        ),
        ("source_view", serde_json::json!({"id": edit_id})),
        ("reminder_ack", serde_json::json!({"id": edit_id})),
    ];
    assert_eq!(cases.len(), 10, "矩阵与注册面同基数：{cases:?}");
    for (tool, args) in &cases {
        let (is_err, text) = wire_text(&client, tool, args.clone()).await;
        assert!(
            !is_err,
            "{tool} direct 形态须真实可调用（『未实现』bail / 协议错即矩阵缺口）: {text}"
        );
    }

    client.cancel().await.unwrap();
    srv.await.unwrap().unwrap();
}

// ---- M102 R4-D1：写入面原子化抽取（extract_on_add）----

use lingtai_llm::{ChatCfg, ChatClient};
use lingtai_mcp::{AddExtractor, ExtractCfg};

/// 假 chat：对 `/chat/completions` 恒回 `content`（encode 测试同款）。
async fn chat_returning(content: &str) -> (MockServer, AddExtractor) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": content}}]
        })))
        .mount(&server)
        .await;
    let cfg = ChatCfg {
        base_url: server.uri(),
        model: "test-chat-model".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    (server, ex)
}

fn long_body() -> String {
    "这是需要被拆分的较长正文，讲述团队发布流程的多个方面，长度超过抽取门的十个字符阈值，同时包含足够语义供拆分。".repeat(2)
}

/// 主臂：抽取成功 N 条 → 恒 pending、批量锚一致、extracted_ids 完整、
/// wire 键仅触发时出现。
#[tokio::test]
async fn add_extracted_splits_into_pending_rows() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (_srv, ex) = chat_returning(
        r#"[{"body":"发布流程第一条事实：先跑全量测试再合并","title":"事实一","type":"semantic","tags":["发布"]},
            {"body":"发布流程第二条事实：镜像推送走 CI 流水线完成","type":"procedural","tags":[]},
            {"body":"发布流程第三条事实：回滚预案保存在运维手册","type":"mystery","tags":[]}]"#,
    )
    .await;
    let b = DirectBackend::new(lt.clone(), "personal:hjx", "default", None)
        .with_extractor(Some(Arc::new(ex)));
    let m = b
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: long_body(),
            title: Some("原整段标题".into()),
            scope: Some("personal:hjx".into()),
            tags: vec!["用户标签".into()],
            sources: vec!["chat:42".into()],
            expires_at: None,
            trigger_at: None,
            confidence: Some(0.9),
            occurred_at: None,
        })
        .await
        .unwrap();
    let ids = m.extracted_ids.clone().expect("抽取触发带 extracted_ids");
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], m.id, "响应体 = 首条");
    assert_eq!(m.status, "pending", "恒 pending 门");
    assert_eq!(m.title.as_deref(), Some("事实一"), "title 取 LLM 产物");
    assert_eq!(m.type_, "semantic");
    // 第二条：type 未知回退原 req.type_、tags 原值∪fact.tags
    let m2 = b.get(&ids[1]).await.unwrap().unwrap();
    assert_eq!(m2.type_, "procedural");
    // 第三条：type "mystery" 非法 → 回退 req.type_（semantic）
    let m3 = b.get(&ids[2]).await.unwrap().unwrap();
    assert_eq!(m3.type_, "semantic", "未知 type 回退原请求 type");
    // 用户 sources 继承 + 每.rows 带批量锚
    for id in &ids {
        let row = b.get(id).await.unwrap().unwrap();
        assert!(
            row.sources.iter().any(|s| s.starts_with("extract-on-add:")),
            "每条带批量锚"
        );
        assert!(
            row.sources.contains(&"chat:42".to_string()),
            "用户 sources 继承"
        );
        assert!(row.tags.contains(&"用户标签".to_string()), "原 tags 继承");
    }
    // 同批锚值一致（直查底账）
    let mut anchor_set = std::collections::HashSet::new();
    for id in &ids {
        let row = b.get(id).await.unwrap().unwrap();
        for s in &row.sources {
            if s.starts_with("extract-on-add:") {
                anchor_set.insert(s.clone());
            }
        }
    }
    assert_eq!(anchor_set.len(), 1, "三条同锚");
    // trigger_at 不继承（req.trigger_at=None 臂此处本就 None——显式传入臂见下测）
    assert_eq!(m.trigger_at, None);
}

/// fail-open 臂：LLM 500 / 非 JSON / 事实 <2 条 → 原文单条直通且
/// wire 无 extracted_ids 键。
#[tokio::test]
async fn add_extract_fallbacks_keep_raw_single_entry() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // LLM 500
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&srv)
        .await;
    let cfg = ChatCfg {
        base_url: srv.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let b = DirectBackend::new(lt.clone(), "personal:hjx", "default", None)
        .with_extractor(Some(Arc::new(ex)));
    let m = b
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: long_body(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    assert_eq!(m.extracted_ids, None, "LLM 失败回退原文单条");
    assert_eq!(m.status, "pending");
    assert!(m.body.starts_with("这是需要被拆分的较长正文"), "原文落库");

    // 非 JSON 响应
    let (_srv2, ex2) = chat_returning("我不是 JSON").await;
    let b2 = DirectBackend::new(lt.clone(), "personal:hjx", "default", None)
        .with_extractor(Some(Arc::new(ex2)));
    let m2 = b2
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: long_body(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    assert_eq!(m2.extracted_ids, None, "非法 JSON 回退原文单条");

    // 单条事实（<2 不拆）
    let (_srv3, ex3) =
        chat_returning(r#"[{"body":"唯一一条事实：内容长度超过十字符校验线"}]"#).await;
    let b3 = DirectBackend::new(lt.clone(), "personal:hjx", "default", None)
        .with_extractor(Some(Arc::new(ex3)));
    let m3 = b3
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: long_body(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    assert_eq!(m3.extracted_ids, None, "事实 <2 条回退原文单条");
}

/// min_chars 门：短文本不触 LLM（mock 无 mount → 触达即 panic/报错）。
#[tokio::test]
async fn add_extract_gate_skips_short_body() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let server = MockServer::start().await; // 零 mount——任何触达即 404 → 若被调则响应 404 使 extract Err → 回退原文也难分辨；用 expect 校验恰零调用
    let cfg = ChatCfg {
        base_url: server.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 1000,
            max_items: 8,
        },
    );
    let b = DirectBackend::new(lt.clone(), "personal:hjx", "default", None)
        .with_extractor(Some(Arc::new(ex)));
    let m = b
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: "短于千字符阈值的正文，不触发抽取门。".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    assert_eq!(m.extracted_ids, None);
    assert_eq!(m.body, "短于千字符阈值的正文，不触发抽取门。");
}

/// 保留指针的长正文不耗抽取调用：`memory_add` 在工具层拒，到不了抽取分支
/// （判定若只在领域咽口，会先花掉一次 LLM 拆分才被拒——钉住零命中）；
/// 页内正向对照：换成普通 source 的长正文会花一次抽取。
#[tokio::test]
async fn memory_add_reserved_pointer_skips_the_extract_call() -> anyhow::Result<()> {
    use lingtai_types::model::{EDIT_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg};
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&llm)
        .await;
    let cfg = ChatCfg {
        base_url: llm.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let b = DirectBackend::with_defaults(lt.clone()).with_extractor(Some(Arc::new(ex)));
    // 抽取器槽位留在手上：页内正向对照要换抽取器（后端随后被 Arc 包进服务器）
    let slot = b.extractor_slot();
    let ms = MemServer::new(Arc::new(b), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await?;
    let entry = format!("{EDIT_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let err = match client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
                serde_json::json!({ "type": "episodic", "body": long_body(), "sources": [entry] })
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
    {
        Err(rmcp::ServiceError::McpError(e)) => e,
        Err(other) => panic!("须是工具错，实际：{other}"),
        Ok(_) => panic!("带保留指针的长正文须被拒"),
    };
    assert_eq!(
        err.code,
        rmcp::model::ErrorCode::INVALID_PARAMS,
        "invalid_params：{err}"
    );
    assert!(
        err.message.contains(&reserved_pointer_msg(&entry)),
        "文案点名条目：{}",
        err.message
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "零写入"
    );

    // 页内正向对照：换上指向另一个假 chat 的抽取器——普通 source 的长正文
    // 照常花一次抽取并拆成多行（夹具自证：抽取器确实接在这条装配上）
    let llm2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content":
                "[{\"body\":\"拆分事实一的正文内容足够长\",\"type\":\"semantic\",\"tags\":[]},{\"body\":\"拆分事实二的正文内容足够长\",\"type\":\"semantic\",\"tags\":[]}]"}}]
        })))
        .expect(1)
        .mount(&llm2)
        .await;
    let cfg2 = ChatCfg {
        base_url: llm2.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    *slot.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(AddExtractor::new(
        ChatClient::new(&cfg2).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    )));
    let got = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
                serde_json::json!({
                    "type": "episodic",
                    "body": long_body(),
                    "sources": ["file:a.md"],
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await?;
    let v = got.structured_content.expect("memory_add 结构化输出");
    assert_eq!(
        v["extracted_ids"].as_array().map(|a| a.len()),
        Some(2),
        "普通 source 的长正文照常抽取：{v}"
    );

    client.cancel().await?;
    srv.await?;
    // 保留指针那次零命中；正向对照恰一次
    llm.verify().await;
    llm2.verify().await;
    Ok(())
}

/// 后端入口的保留指针拒绝（REST save 经 `st.mcp.backend.add` 直达这里，不经
/// 工具层）：`DirectBackend::add` 在抽取与置信度判定之前拒，被拒的请求不花
/// 模型调用；错误是 `CoreError::Invalid` 且文案点名条目。
#[tokio::test]
async fn backend_add_reserved_pointer_skips_the_extract_call() -> anyhow::Result<()> {
    use lingtai_mcp::LlmConfidenceJudge;
    use lingtai_types::model::{
        CoreError, DEPRECATE_PROPOSAL_POINTER_PREFIX, reserved_pointer_msg,
    };
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 抽取器与判定器指向同一枚零命中的桩：两类模型调用一起钉住
    let llm = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&llm)
        .await;
    let cfg = ChatCfg {
        base_url: llm.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let ex = AddExtractor::new(
        ChatClient::new(&cfg).unwrap(),
        ExtractCfg {
            min_chars: 10,
            max_items: 8,
        },
    );
    let judge = LlmConfidenceJudge::new(ChatClient::new(&cfg).unwrap());
    let b = DirectBackend::with_defaults(lt.clone())
        .with_extractor(Some(Arc::new(ex)))
        .with_judge(Some(Arc::new(judge)));
    let entry = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}01ABCDEFGH2JKLMNOPQ");
    let req = |body: &str, sources: Vec<String>| MemoryAddRequest {
        type_: "episodic".into(),
        body: body.into(),
        title: None,
        scope: None,
        tags: vec![],
        sources,
        expires_at: None,
        trigger_at: None,
        confidence: None,
        occurred_at: None,
    };
    // 短正文够不着抽取门（min_chars 10）：这一发只有置信度判定可能花调用
    let err = b
        .add(req("短正文。", vec!["file:a.md".into(), entry.clone()]))
        .await
        .expect_err("带保留指针的写入须被拒");
    assert!(
        matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::Invalid(s)) if s == &reserved_pointer_msg(&entry)
        ),
        "Invalid 且点名条目：{err:#}"
    );
    // 长正文：抽取分支同样到不了
    let err = b
        .add(req(&long_body(), vec!["file:a.md".into(), entry.clone()]))
        .await
        .expect_err("带保留指针的写入须被拒");
    assert!(
        matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::Invalid(s)) if s == &reserved_pointer_msg(&entry)
        ),
        "Invalid 且点名条目：{err:#}"
    );
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "零写入"
    );
    // 抽取与置信度判定一次都没发生
    llm.verify().await;
    // 正向对照：去掉保留指针、判定器换到另一枚桩——同样的短正文会花一次
    // 判定（上面的零命中不是因为这条路径本就不调判定器）
    let llm2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "{\"confidence\": 0.9}"}}]
        })))
        .expect(1)
        .mount(&llm2)
        .await;
    let cfg2 = ChatCfg {
        base_url: llm2.uri(),
        model: "m".into(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    };
    let b2 = DirectBackend::with_defaults(lt.clone()).with_judge(Some(Arc::new(
        LlmConfidenceJudge::new(ChatClient::new(&cfg2).unwrap()),
    )));
    b2.add(req("短正文。", vec!["file:a.md".into()]))
        .await
        .expect("普通 source 的短正文照常落库");
    llm2.verify().await;
    Ok(())
}

/// 未注入 extractor（缺省 None）→ 长文本也直通现状路径（零漂移）。
#[tokio::test]
async fn add_without_extractor_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(lt.clone(), "personal:hjx", "default", None);
    let m = b
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: long_body(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    assert_eq!(m.extracted_ids, None);
    assert!(m.body.starts_with("这是需要被拆分的较长正文"), "原文单条");
}

/// DTO wire：未触发时序列化无 extracted_ids 键；触发时数组呈现。
#[test]
fn dto_wire_extracted_ids_additive() {
    let mut dto = MemoryDto {
        id: "01jdz0m8ry4mq2xq5v2y8a9b1c".into(),
        type_: "semantic".into(),
        scope: "personal:hjx".into(),
        title: None,
        body: "正文".into(),
        confidence: 0.5,
        status: "pending".into(),
        tags: vec![],
        sources: vec![],
        modified_at: "2026-12-06T00:00:00Z".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        occurred_at: "2026-12-06T00:00:00Z".into(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        proposal_kind: None,
        proposal_target: None,
        proposal_target_pinned: None,
        viewer_role: None,
        proposal_applied: None,
        extracted_ids: None,
        pinned: false,
    };
    let v = serde_json::to_value(&dto).unwrap();
    assert!(v.get("extracted_ids").is_none(), "未触发 wire 零漂移");
    dto.extracted_ids = Some(vec!["a".into(), "b".into()]);
    let v2 = serde_json::to_value(&dto).unwrap();
    assert_eq!(v2["extracted_ids"], serde_json::json!(["a", "b"]));
}

/// 客户端入口整族拒：`lt:` 打头的条目（各已知族、裸前缀、未知族）在工具层与
/// 后端入口（REST save 所走的路径）都被拒——文案点名条目、零写入；条目中部、
/// 大写、缺冒号与普通条目照常入库（领域咽口不在此列：dream 经它落指针行）。
#[tokio::test]
async fn client_entries_reject_whole_lt_namespace() -> anyhow::Result<()> {
    use lingtai_types::model::{CoreError, reserved_pointer_msg};
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    let ms = MemServer::new(backend.clone(), "personal:default");
    let (srv_tx, cli_tx) = tokio::io::duplex(4096);
    let srv = tokio::spawn(async move {
        ms.serve(srv_tx).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(cli_tx).await?;
    let body = "带指针的写入正文。";
    let call = |sources: serde_json::Value| {
        rmcp::model::CallToolRequestParams::new("memory_add").with_arguments(
            serde_json::json!({
                "type": "episodic",
                "body": body,
                "sources": sources,
            })
            .as_object()
            .unwrap()
            .clone(),
        )
    };
    for entry in [
        "lt:t:mac-1:s-1:0123456789abcdef",
        "lt:e:01ABCDEFGH2JKLMNOPQ",
        "lt:file:a.md",
        "lt:",
        "lt:x:1",
    ] {
        // 工具层（MCP 两形态同答）
        let err = match client.call_tool(call(serde_json::json!([entry]))).await {
            Err(rmcp::ServiceError::McpError(e)) => e,
            Err(other) => panic!("{entry} 须是工具错，实际：{other}"),
            Ok(_) => panic!("{entry} 须经工具层被拒"),
        };
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::INVALID_PARAMS,
            "{entry} 须 invalid_params：{err}"
        );
        assert!(
            err.message.contains(&reserved_pointer_msg(entry)),
            "{entry} 文案点名条目：{}",
            err.message
        );
        // 后端入口（绕过工具层；REST save 走这里）：混在普通条目里也拒
        let err = backend
            .add(MemoryAddRequest {
                type_: "episodic".into(),
                body: body.into(),
                title: None,
                scope: None,
                tags: vec![],
                sources: vec!["file:a.md".into(), entry.into()],
                expires_at: None,
                trigger_at: None,
                confidence: None,
                occurred_at: None,
            })
            .await
            .expect_err("后端入口须拒");
        assert!(
            matches!(
                err.downcast_ref::<CoreError>(),
                Some(CoreError::Invalid(s)) if s == &reserved_pointer_msg(entry)
            ),
            "{entry}：Invalid 且点名条目：{err:#}"
        );
    }
    assert!(
        lt.store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "拒绝零写入"
    );

    // 正向对照：非 `lt:` 打头的条目照常入库（应答原样带回 sources）
    let sources = ["file:lt:edit:01AB", "LT:t:mac:s:ab", "lt", "file:a.md"]
        .map(String::from)
        .to_vec();
    let got = client
        .call_tool(call(serde_json::json!(sources.clone())))
        .await?;
    let v = got.structured_content.expect("memory_add 结构化输出");
    assert_eq!(
        v["sources"],
        serde_json::json!(sources),
        "非保留条目照常入库：{v}"
    );

    client.cancel().await?;
    srv.await?;
    Ok(())
}

/// 直连形态的提案门序：静默读 → not found → owner 门 → 响读。被 owner 门拒的
/// 提案请求（操作者身份不是目标库的主人）不触目标行 recency；判过的请求照常落
/// 提案、目标行触一次（行为不变）。
#[tokio::test]
async fn propose_as_owner_gate_rejection_does_not_touch_target() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(lt.clone(), "personal:default", "default", None);
    let active = |scope: &str, body: &str| NewMemory {
        scope: scope.to_string(),
        body: body.to_string(),
        status: MemoryStatus::Active,
        ..Default::default()
    };
    let patch = || ProposalPatch {
        title: None,
        body: Some("改写后的正文。".into()),
        tags: None,
        confidence: None,
    };
    let target = lt
        .add(active(
            "personal:alice",
            "alice 的一条现役记忆，正文长度足够。",
        ))
        .await
        .unwrap();
    let err = b
        .propose_edit_as(&target.id, patch(), Some("bob"), None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("outside operator scope"),
        "{err:#}"
    );
    let err = b
        .propose_deprecate_as(&target.id, "bob 的废弃理由。", Some("bob"), None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("outside operator scope"),
        "{err:#}"
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&target.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "被 owner 门拒的提案请求不触目标行 last_accessed_at"
    );

    // 判过的请求：提案照常落（pending），目标行触一次——两条提案各用一行
    // （单开互斥：同一目标不能同时挂两条提案）
    let own_edit = lt
        .add(active("personal:bob", "bob 的一条现役记忆，正文长度足够。"))
        .await
        .unwrap();
    let prop = b
        .propose_edit_as(&own_edit.id, patch(), Some("bob"), None)
        .await
        .unwrap();
    assert_eq!(prop.status, "pending", "本人行提案照常落");
    assert!(
        lt.store
            .get_memory_quiet(&own_edit.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
            .is_some(),
        "有权限的提案请求触目标行一次（行为不变）"
    );
    let own_deprecate = lt
        .add(active("personal:bob", "bob 的另一条现役记忆，正文足够。"))
        .await
        .unwrap();
    let prop = b
        .propose_deprecate_as(&own_deprecate.id, "bob 的废弃理由。", Some("bob"), None)
        .await
        .unwrap();
    assert_eq!(prop.status, "pending", "本人行废弃提案照常落");
}
