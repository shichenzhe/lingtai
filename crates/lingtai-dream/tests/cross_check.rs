//! on-write 横向对账（cross_check）行为测试。检索路自 T1 fix1 起
//! 是**纯向量 knn**：基建 = 2 维向量库（`open_with_dims`）+ wiremock 假
//! `/embeddings` 端点（对账查询向量）+ 挂 embedder，旧条向量由用例
//! `upsert_vector` 直接种入（title+\n\n+body 的 embed_text 域由查询侧
//! 断言锁）。覆盖面：①矛盾对 supersede（旧条 archived +
//! `memories.approved` pipeline=audit_on_write 事件 + 落款带新条 id）
//! ②coexist/consistent 不动作 ③new_suspect 新条 conflict 进 /review
//! （conflict 状态面）④智能门（无近邻 / 低相似 top-1 余弦 < 0.35 /
//! 无 embedder 部署）零 LLM 调用 ⑤`audit_on_write=false` 钩子短路的
//! encode 集成面在 tests/encode.rs（零漂移锁）⑥失败分类（对账 chat
//! HTTP 5xx / 整轮不可达 / 坏 JSON / old 序号越界 → 计数跳过不阻断；
//! **查询嵌入 5xx → RetrievalError**——检索前提失败）。另锁：近邻排除
//! 新条自身、knn 限同 scope（异 scope
//! 向量恒等也不串检）、查询向量 embed_text 同域、请求形状（prompt
//! 逐字 + user JSON）。
//! ③ 扩展——new_suspect 追加落 conflicts
//! 行（kind=on_write_suspect / 左旧右新 / open / evidence 脱敏摘要）+
//! `conflicts.opened` 事件（payload conflict_id/left/right/kind additive）
//! ；非触发分支（supersede/coexist/consistent/unverifiable）零落行。
//! M105 扩展——supersede 时间倒挂硬守卫（降级 NewSuspect）/ 时间正序
//! 放行照常归档 / event_date payload 双面契约（null 形态零漂移锚）。

use lingtai_dream::cross_check::{CROSS_CHECK_SYSTEM_PROMPT, Outcome, Verdict, cross_check};
use lingtai_llm::{ChatCfg, ChatClient, EmbedCfg};
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_CONFLICT_OPENED;
use lingtai_search::vector::Embedder;
use lingtai_types::model::{
    ConflictKind, ConflictStatus, MemoryStatus, MemoryType, NewMemory, NewTranscript,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 对账落表的 conflicts 行归属 owner（与 SCOPE `personal:hjx` 的记忆归属
/// 一致——调用方显式传入的 cross_check owner 参数）。
const OWNER: &str = "hjx";

/// 对账查询向量（假 embeddings 对任意输入恒回）——2 维平面第一象限。
const Q: [f32; 2] = [0.95, 0.15];
/// 语义相关旧条向量（cos ≈ 0.998 ≫ 0.35 门）。
const NEAR: [f32; 2] = [0.99, 0.1];
/// 无关旧条向量（cos ≈ 0.256 < 0.35 门）。
const FAR: [f32; 2] = [0.1, 0.99];

/// 假 chat：对 `/chat/completions` 恒回 `assistant_content`（200）。
/// 不设 expect 次数：门下/无近邻轮次不触达 LLM，drop 校验不得因此报错。
async fn chat_returning(assistant_content: &str) -> (MockServer, ChatClient) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": assistant_content}}]
        })))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    (server, chat)
}

fn chat_cfg(base: &str) -> ChatCfg {
    ChatCfg {
        base_url: base.to_string(),
        model: "test-chat-model".to_string(),
        api_key: None,
        enable_thinking: None,
        timeout_secs: None,
    }
}

/// 整轮不可达路径：端口 1 属特权端口且在临时端口范围之外，直连必拒绝。
/// `with_no_proxy` 直连避免系统代理把"连接被拒"改写成 HTTP 502。
fn dead_chat() -> ChatClient {
    ChatClient::new(&chat_cfg("http://127.0.0.1:1/v1"))
        .unwrap()
        .with_no_proxy()
        .unwrap()
}

/// 假 embeddings：对 `/embeddings` 恒回 `vec`（对账查询向量——
/// cross_check 只嵌查询一处，单条响应即可）。
async fn embeddings_returning(vec: [f32; 2]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": vec}]
        })))
        .mount(&server)
        .await;
    server
}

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

/// knn 检索基建（T1 fix1）：2 维向量库 + 假 `/embeddings`（查询向量 =
/// `query_vec`）+ 挂 embedder。返回 (门面, embeddings server)——server
/// 须存活至断言完（wiremock drop 即关停）。
async fn knn_harness(dir: &std::path::Path, query_vec: [f32; 2]) -> (Lingtai, MockServer) {
    let lt = Lingtai::open_with_dims(dir, 2).unwrap();
    let server = embeddings_returning(query_vec).await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    (lt, server)
}

/// 旧条向量直种（2 维与库同维——嵌入文本域由查询侧断言锁，这里只造
/// 余弦几何）。
async fn seed_vector(lt: &Lingtai, id: &str, v: [f32; 2]) {
    lt.store.upsert_vector(id, 2, &v).await.unwrap();
}

/// 一条 active 记忆（scope 参数化——横向对账按同 scope 检索）。
async fn active_memory(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    body: &str,
) -> lingtai_types::model::Memory {
    active_memory_with_sources(
        lt,
        scope,
        title,
        body,
        vec!["lt:t:mac-1:s-x:0123456789abcdef".into()],
    )
    .await
}

/// 一条 active 记忆，sources 显式给定（M105 指针族用例——事件时间守卫）。
async fn active_memory_with_sources(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    body: &str,
    sources: Vec<String>,
) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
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

/// 定 `at` upsert 一条 transcript（事件时间可控——M105 时间守卫用例）。
/// session_id 显式给定：transcripts 按 (owner, machine, session_id)
/// upsert，同会话二次 upsert 整体替换——两造必须异会话才共存。
async fn upsert_transcript_at(
    lt: &Lingtai,
    session_id: &str,
    at: &str,
    content: &str,
) -> lingtai_types::model::TranscriptRecord {
    lt.store
        .upsert_transcript_tristate_timed(
            &NewTranscript {
                owner: OWNER.into(),
                machine: "mac-1".into(),
                project: "lingtai".into(),
                session_id: session_id.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            },
            Some(at),
        )
        .await
        .unwrap()
        .record
}

/// 旧格式指针（`lt:t:<machine>:<date>:<rowid>`——resolve_pointer 旧格式
/// 路径按行 id 回表，事件时间即行 `at`）。
fn legacy_pointer(t: &lingtai_types::model::TranscriptRecord) -> String {
    format!(
        "lt:t:{}:{}:{}",
        t.machine,
        t.at.split('T').next().unwrap_or(""),
        t.id
    )
}

/// 直查 memory_versions（version_no, actor, reason）：archived/conflict
/// 落款断言用（只读连接，路径按 open 约定
/// `<data_dir>/lingtai.db`）。
fn versions_of(data_dir: &std::path::Path, memory_id: &str) -> Vec<(i64, String, String)> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT version_no, actor, reason FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )
        .unwrap();
    stmt.query_map([memory_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// 直查 events 表的 memories.approved payload（沿 encode 测试同款；
/// list_recent_events 不回 payload，需逐条 payload 断言）。
fn approved_payloads(data_dir: &std::path::Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT payload FROM events WHERE kind = 'memories.approved' ORDER BY id ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .map(|p| serde_json::from_str(&p).unwrap())
        .collect()
}

/// 从捕获请求解析 user JSON（messages[1]）。
fn user_json_of(req: &wiremock::Request) -> serde_json::Value {
    let body: serde_json::Value = req.body_json().expect("json body");
    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap()
}

/// 非触发面共用断言：零 conflicts 行 + 零 `conflicts.opened` 事件。
async fn assert_conflicts_empty(lt: &Lingtai, ctx: &str) {
    assert!(
        lt.store
            .list_conflicts(None, &[], 10, 0)
            .await
            .unwrap()
            .is_empty(),
        "{ctx}：不落矛盾行"
    );
    assert!(
        lt.store
            .list_events_by_kind(EVENT_CONFLICT_OPENED, 10)
            .await
            .unwrap()
            .is_empty(),
        "{ctx}：不落 conflicts.opened 事件"
    );
}

const SCOPE: &str = "personal:hjx";

/// ① 矛盾对（同 scope 新旧矛盾）→ SupersedeOld：旧条 archived（落款
/// `audit_write: superseded by <新条id>`）+ `memories.approved` 事件
/// （actor=dream，pipeline=audit_on_write，reason 带 successor id——沿
/// §B1 形态）+ 新条不动（active）。请求形状：system prompt 逐字 +
/// user JSON {new_memory, neighbors} + 查询向量 embed_text 同域
/// （title+\n\n+body——与库内存量向量同域，knn 才有效）。
#[tokio::test]
async fn contradiction_supersedes_old_archives_and_appends_event() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(
        &lt,
        SCOPE,
        "选型 npm",
        "本仓库统一用 npm 管理依赖，不再用 pnpm。",
    )
    .await;

    let (server, chat) = chat_returning(
        r#"{"verdict":"supersede","reason":"旧记忆称统一用 pnpm，新记忆纠正为 npm，同一主题陈述相反","old":1}"#,
    )
    .await;

    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::SupersedeOld {
            old_id: old.id.clone()
        }),
        "矛盾对 → supersede 裁决，old_id 指向近邻旧条"
    );

    // 旧条 archived（软删可回滚），落款带新条 id（人工排查 grep 锚）
    let got = lt.store.get_memory(&old.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Archived, "旧条被新代旧归档");
    assert_eq!(got.body, old.body, "旧条正文不动（仅状态位）");
    let versions = versions_of(dir.path(), &old.id);
    assert_eq!(versions.len(), 1, "归档落一条版本快照");
    assert_eq!(versions[0].1, "dream");
    assert_eq!(
        versions[0].2,
        format!("audit_write: superseded by {}", new.id),
        "固定落款（LLM 依据不进版本链——落款惯例）"
    );

    // 新条不动：仍 active、不落版本
    let got = lt.store.get_memory(&new.id).await.unwrap().unwrap();
    assert_eq!(got.status, MemoryStatus::Active);
    assert!(versions_of(dir.path(), &new.id).is_empty());

    // memories.approved 事件：actor=dream、pipeline=audit_on_write、
    // memory_id=旧条（被治理对象，详情页版本历史即回滚导航）、reason 带
    // successor（新条）id
    let payloads = approved_payloads(dir.path());
    assert_eq!(payloads.len(), 1, "supersede 落一条 approved 事件");
    assert_eq!(
        payloads[0],
        json!({
            "memory_id": old.id,
            "pipeline": "audit_on_write",
            "reason": format!("auto: superseded by {}", new.id),
        })
    );

    // 查询向量同域锁：恰一次查询嵌入，input[0] = 新条 embed_text 形态
    // （title+\n\n+body——库内存量向量即此形态嵌入）
    let embs = embed_server.received_requests().await.expect("captured");
    assert_eq!(embs.len(), 1, "对账恰一次查询嵌入");
    let ebody: serde_json::Value = embs[0].body_json().expect("json body");
    assert_eq!(
        ebody["input"][0],
        json!("选型 npm\n\n本仓库统一用 npm 管理依赖，不再用 pnpm。"),
        "查询向量必须用 embed_text 形态（与库内向量同域）"
    );

    // 请求形状：system=CROSS_CHECK_SYSTEM_PROMPT（逐字）；user=JSON
    // {new_memory:{title,body}, neighbors:[{index,title,body}]}
    let reqs = server.received_requests().await.expect("captured requests");
    assert_eq!(reqs.len(), 1, "一次对账调用");
    let body: serde_json::Value = reqs[0].body_json().expect("json body");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"].as_str(),
        Some(CROSS_CHECK_SYSTEM_PROMPT)
    );
    let user = user_json_of(&reqs[0]);
    assert_eq!(user["new_memory"]["title"], json!("选型 npm"));
    assert_eq!(
        user["new_memory"]["body"],
        json!("本仓库统一用 npm 管理依赖，不再用 pnpm。")
    );
    assert_eq!(user["neighbors"].as_array().unwrap().len(), 1);
    assert_eq!(user["neighbors"][0]["index"], json!(1));
    assert_eq!(
        user["neighbors"][0]["body"],
        json!("本仓库统一用 pnpm 管理依赖。")
    );
    // M105 event_date 面：夹具指针反解不出（库内无该会话行）→ null
    // ——时间守卫放行（零漂移锚）+ null 形态契约锁定
    assert_eq!(
        user["new_memory"]["event_date"],
        serde_json::Value::Null,
        "无事件日期 → null（守卫放行）"
    );
    assert_eq!(user["neighbors"][0]["event_date"], serde_json::Value::Null);

    // supersede 非触发面——零 conflicts 行、零 opened 事件
    assert_conflicts_empty(&lt, "supersede 正常路不落矛盾行").await;
}

/// ① 伴生：新条向量已落库时（encode 的后台嵌入与对账并发——竞态窗）
/// 自身余弦恒 1.0 必居 knn 榜首——近邻面必须剔除新条 id（否则把新条
/// 自己当矛盾对象归档）。
#[tokio::test]
async fn neighbor_retrieval_excludes_the_new_memory_itself() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    // 新条向量 = 查询向量（自身余弦 1.0，knn 榜首）
    let new = active_memory(&lt, SCOPE, "选型", "本仓库统一用 npm 管理依赖。").await;
    seed_vector(&lt, &new.id, Q).await;

    let (server, chat) = chat_returning(
        r#"{"verdict":"supersede","reason":"pnpm 与 npm 矛盾，新记忆正确","old":1}"#,
    )
    .await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::SupersedeOld {
            old_id: old.id.clone()
        })
    );

    // 送审 neighbors 只含旧条（新条自身被剔除）：old=1 解析到旧条
    let reqs = server.received_requests().await.expect("captured requests");
    let user = user_json_of(&reqs[0]);
    let neighbors = user["neighbors"].as_array().unwrap();
    assert_eq!(neighbors.len(), 1, "近邻面不含新条自身");
    assert_eq!(neighbors[0]["body"], json!("本仓库统一用 pnpm 管理依赖。"));
    // 新条仍 active（不得自我归档）
    assert_eq!(
        lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
}

/// ② coexist / consistent：不动作（双 active、不落版本、不落事件）。
#[tokio::test]
async fn coexist_and_consistent_leave_both_active_no_action() {
    for verdict in ["coexist", "consistent"] {
        let dir = tempfile::tempdir().unwrap();
        let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
        let old = active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await;
        seed_vector(&lt, &old.id, NEAR).await;
        let new = active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await;

        let (server, chat) =
            chat_returning(&format!(r#"{{"verdict":"{verdict}","reason":"依据"}}"#)).await;
        let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
        assert_eq!(
            outcome,
            Outcome::Decided(match verdict {
                "coexist" => Verdict::Coexist,
                _ => Verdict::Consistent,
            }),
            "{verdict} 裁决"
        );
        assert_eq!(
            lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "{verdict}：旧条不动"
        );
        assert_eq!(
            lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "{verdict}：新条不动"
        );
        assert!(
            versions_of(dir.path(), &old.id).is_empty(),
            "{verdict}：不落版本"
        );
        assert!(
            approved_payloads(dir.path()).is_empty(),
            "{verdict}：不落 approved 事件"
        );
        assert_conflicts_empty(&lt, &format!("{verdict}：不落矛盾行")).await;
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

/// ③ 新疑（new_suspect）：新条照常在场（不拒新）但置 conflict
/// 进 /review（conflict 状态面——/review 收 conflict），落款指向矛盾旧条；
/// 旧条不动。
#[tokio::test]
async fn new_suspect_flags_new_conflict_visible_in_review() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (_s, chat) =
        chat_returning(r#"{"verdict":"new_suspect","reason":"旧记忆更可信，新记忆可疑","old":1}"#)
            .await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::NewSuspect {
            old_id: Some(old.id.clone())
        })
    );

    // 新条 conflict（/review 面按 conflict 状态收口），落款带旧条 id
    let got = lt.store.get_memory(&new.id).await.unwrap().unwrap();
    assert_eq!(
        got.status,
        MemoryStatus::Conflict,
        "新疑 → conflict 进 /review"
    );
    let versions = versions_of(dir.path(), &new.id);
    assert_eq!((versions.len(), versions[0].1.as_str()), (1, "dream"));
    assert_eq!(
        versions[0].2,
        format!("audit_write: suspect contradiction vs {}", old.id),
        "落款指向矛盾旧条（/review 的矛盾原因行）"
    );
    // 旧条不动；无 supersede 事件（未自动治理——人审安全阀）
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(approved_payloads(dir.path()).is_empty());

    // /review 可见面 = conflict 状态列表含新条
    let conflicts = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Conflict), None, None, None, 10, 0)
        .await
        .unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].id, new.id);
}

/// ③ new_suspect 追加落 conflicts 行——
/// kind=on_write_suspect、left=矛盾旧条、right=嫌疑新条（左旧右新）、
/// status=open、owner=调用方传入的新记忆归属、evidence=LLM 一句依据
/// （redact 通道产物；关态直通原文）——**既有置 Conflict 行为不变**
/// （纯追加）。事件 `conflicts.opened`（actor=dream，payload 四键
/// conflict_id/left/right/kind additive；conflict_id 与行 id 互证）。
#[tokio::test]
async fn new_suspect_inserts_conflict_row_and_opened_event() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (_s, chat) =
        chat_returning(r#"{"verdict":"new_suspect","reason":"旧记忆更可信，新记忆可疑","old":1}"#)
            .await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::NewSuspect {
            old_id: Some(old.id.clone())
        })
    );

    // conflicts 行：恰一行，矛盾对左旧右新、初态 open、裁决面字段全空
    let rows = lt.store.list_conflicts(None, &[], 10, 0).await.unwrap();
    assert_eq!(rows.len(), 1, "new_suspect 恰落一行矛盾记录");
    let row = &rows[0];
    assert_eq!(row.kind, ConflictKind::OnWriteSuspect, "两源枚举之一");
    assert_eq!(row.left_id, old.id, "left = 矛盾旧条");
    assert_eq!(
        row.right_id.as_deref(),
        Some(new.id.as_str()),
        "right = 嫌疑新条"
    );
    assert_eq!(row.status, ConflictStatus::Open, "初态 open");
    assert_eq!(row.owner, OWNER, "owner 与新记忆归属一致");
    assert_eq!(
        row.evidence.as_deref(),
        Some("旧记忆更可信，新记忆可疑"),
        "evidence = LLM 依据（关态直通）"
    );
    assert_eq!(row.resolution, None, "裁决结论留空（待人工）");
    assert_eq!(row.resolved_by, None);
    assert_eq!(row.resolved_at, None);
    assert!(!row.created_at.is_empty(), "created_at 服务端生成");
    // get_conflict 按 id 直取同形（与 list 读回一致）
    assert_eq!(
        lt.store.get_conflict(&row.id).await.unwrap().as_ref(),
        Some(row),
        "get_conflict 命中同形"
    );
    assert!(
        lt.store
            .get_conflict("01nonexistent")
            .await
            .unwrap()
            .is_none(),
        "未命中 None"
    );

    // conflicts.opened 事件：actor=dream、payload 四键（right 显式非 null）
    let evs = lt
        .store
        .list_events_by_kind(EVENT_CONFLICT_OPENED, 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1, "恰一条 opened 事件");
    assert_eq!(evs[0].actor, "dream");
    assert_eq!(evs[0].kind, EVENT_CONFLICT_OPENED);
    assert_eq!(
        evs[0].payload,
        json!({
            "conflict_id": row.id,
            "left": old.id,
            "right": new.id,
            "kind": "on_write_suspect",
        }),
        "payload 键面：conflict_id/left/right/kind（additive，id 与行互证）"
    );

    // 既有行为不变锚：新条 Conflict 进 /review、旧条不动
    assert_eq!(
        lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
        MemoryStatus::Conflict
    );
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
}

/// ③ 伴生：new_suspect 无 old 字段（LLM 指不出矛盾对象）→
/// 仍落行——退化**单侧形态** left=新条、right=NULL（right NULL = 裁决
/// 对象即 left，与 unverifiable 单侧同构；队列不漏 flagged 记忆），
/// 事件 payload right=null。
#[tokio::test]
async fn new_suspect_without_old_inserts_single_sided_row() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (_s, chat) = chat_returning(r#"{"verdict":"new_suspect","reason":"可疑"}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::NewSuspect { old_id: None })
    );

    let rows = lt.store.list_conflicts(None, &[], 10, 0).await.unwrap();
    assert_eq!(rows.len(), 1, "无 old 也落行（队列完整）");
    assert_eq!(rows[0].kind, ConflictKind::OnWriteSuspect);
    assert_eq!(rows[0].left_id, new.id, "单侧形态：left = 嫌疑新条自身");
    assert_eq!(rows[0].right_id, None, "right NULL（无矛盾对侧）");
    assert_eq!(rows[0].status, ConflictStatus::Open);
    let evs = lt
        .store
        .list_events_by_kind(EVENT_CONFLICT_OPENED, 10)
        .await
        .unwrap();
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].payload["conflict_id"], json!(rows[0].id));
    assert_eq!(evs[0].payload["left"], json!(new.id));
    assert_eq!(
        evs[0].payload["right"],
        serde_json::Value::Null,
        "right=null"
    );
    assert_eq!(evs[0].payload["kind"], json!("on_write_suspect"));
}

/// ③ 伴生：evidence 经 redact 通道——开态下 LLM 依据中的凭据
/// 形态替换为 `[REDACTED:*]` 后入表（脱敏摘要），命中计入 redacted 出参
/// （并入 encode 报告面）。
#[tokio::test]
async fn new_suspect_evidence_redacted_when_redact_on() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (_s, chat) = chat_returning(
        r#"{"verdict":"new_suspect","reason":"新条回显了密钥 sk-abcdefghijklmnopqrst 与旧条矛盾","old":1}"#,
    )
    .await;
    let mut redacted = 0usize;
    let outcome = cross_check(&lt, &chat, &new, OWNER, true, true, &mut redacted).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::NewSuspect {
            old_id: Some(old.id.clone())
        })
    );
    let rows = lt.store.list_conflicts(None, &[], 10, 0).await.unwrap();
    assert_eq!(rows.len(), 1);
    let evidence = rows[0].evidence.as_deref().unwrap_or_default();
    assert!(
        evidence.contains("[REDACTED:api_key"),
        "凭据形态替换后入表：{evidence}"
    );
    assert!(
        !evidence.contains("sk-abcdefghijklmnopqrst"),
        "原凭据不得入表：{evidence}"
    );
    assert!(redacted >= 1, "命中计入 redacted 出参（实测 {redacted}）");
}

/// ③ 伴生：new_suspect 无 old 字段（LLM 指不出矛盾对象）→ 仍置 conflict，
/// 落款退通用文案（安全阀不依赖 LLM 给全字段）。
#[tokio::test]
async fn new_suspect_without_old_still_flags_generic_reason() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (_s, chat) = chat_returning(r#"{"verdict":"new_suspect","reason":"可疑"}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::NewSuspect { old_id: None })
    );
    assert_eq!(
        lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
        MemoryStatus::Conflict
    );
    assert_eq!(
        versions_of(dir.path(), &new.id)[0].2,
        "audit_write: suspected contradiction, needs human review"
    );
}

/// ④ 智能门——无近邻（异 scope 不串检）→ 零 LLM 调用。
/// 异 scope 旧条向量与查询向量**恒等**（余弦 1.0）：若 scope 下推失效
/// 必过门触 LLM——本测试即 scope 隔离的活性锁。
#[tokio::test]
async fn no_neighbors_gates_without_llm_call() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, embed_server) = knn_harness(dir.path(), Q).await;
    // 异 scope 旧条：knn filter 同 scope 精确下推，不得串检
    let other = active_memory(
        &lt,
        "personal:other",
        "选型 pnpm",
        "本仓库统一用 pnpm 管理依赖。",
    )
    .await;
    seed_vector(&lt, &other.id, Q).await; // 与查询恒等——串检即穿门
    let new = active_memory(&lt, SCOPE, "无关", "周一站会改到下午三点。").await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(outcome, Outcome::Gated, "无近邻 → 门下（零 LLM 调用）");
    assert!(server.received_requests().await.unwrap().is_empty());
    assert_eq!(
        embed_server.received_requests().await.unwrap().len(),
        1,
        "检索照跑（查询嵌入发生过）——门下是因为无近邻，不是检索缺席"
    );
    assert_eq!(
        lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
}

/// ④ 智能门——低相似（近邻在场但 top-1 余弦 < 0.35）：无关旧条向量
/// （cos ≈ 0.256）→ 门下零 LLM 调用（knn 命中后的分数语义——T1 fix1
/// 换域锚：门拦的是余弦域弱相似，不是 RRF 融合分）。
#[tokio::test]
async fn low_similarity_top1_gates_without_llm_call() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, embed_server) = knn_harness(dir.path(), Q).await;
    // 无关旧条（同 scope、有余量词面重叠——词面近邻但语义正交）
    let old = active_memory(&lt, SCOPE, "排期", "本周专注前端构建工具链。").await;
    seed_vector(&lt, &old.id, FAR).await;
    let new = active_memory(&lt, SCOPE, "选型", "本仓库统一用 npm 管理依赖。").await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Gated,
        "低相似 top-1（余弦 < 0.35）→ 门下（零 LLM 调用）"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "门下不得触达 LLM"
    );
    assert_eq!(
        embed_server.received_requests().await.unwrap().len(),
        1,
        "knn 照跑（命中后门上分数）——不是检索失败"
    );
    assert_eq!(
        lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
}

/// ④ 伴生（re-review Med）：Pending 旧条不参与对账——knn filter 仅
/// Active。歧视性形态：6 条 Pending 向量对查询的余弦全部高于真相关
/// Active 旧条（挤占 N+1=6 召回窗），若 filter 收 Pending 则 Active 被
/// 挤出 rank 窗 → 门下零 LLM（覆盖面回退）；Active-only 下照常对账。
#[tokio::test]
async fn pending_crowd_does_not_push_active_out_of_recall_window() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    // 6 条 Pending：向量对 Q 的余弦全部 > cos(Q, NEAR) ≈ 0.9984
    // （k = N+1 = 6——恰好挤满召回窗）
    let crowd = [
        [0.96, 0.15],
        [0.958, 0.15],
        [0.956, 0.15],
        [0.954, 0.15],
        [0.952, 0.15],
        [0.95, 0.16],
    ];
    for (i, v) in crowd.iter().enumerate() {
        let p = lt
            .add(NewMemory {
                type_: MemoryType::Episodic,
                scope: SCOPE.into(),
                title: Some(format!("待复核 {i}")),
                body: format!("待复核事项 {i}：本仓库构建工具链。"),
                confidence: 0.8,
                status: MemoryStatus::Pending,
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
        seed_vector(&lt, &p.id, *v).await;
    }
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (server, chat) = chat_returning(
        r#"{"verdict":"supersede","reason":"旧记忆称 pnpm，新记忆纠正为 npm","old":1}"#,
    )
    .await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::SupersedeOld {
            old_id: old.id.clone()
        }),
        "Active 旧条不被 Pending 挤出召回窗——对账照常触达"
    );
    // 送审 neighbors 只含 Active 旧条（Pending 不进对账面）
    let reqs = server.received_requests().await.expect("captured requests");
    let user = user_json_of(&reqs[0]);
    let neighbors = user["neighbors"].as_array().unwrap();
    assert_eq!(neighbors.len(), 1, "Pending 旧条不进送审面");
    assert_eq!(neighbors[0]["body"], json!("本仓库统一用 pnpm 管理依赖。"));
}

/// ④ 智能门——无 embedder 部署（无 `[llm.embedding]`）→ `Outcome::Gated`
/// 返回（无查询向量源即 Gated）：近邻向量在场也不
/// 检索（无查询向量源），零 LLM 调用零写入。
#[tokio::test]
async fn no_embedder_gates_without_llm_call() {
    let dir = tempfile::tempdir().unwrap();
    // 不挂 embedder（近邻向量在场——证明门来自 embedder 缺席而非无近邻）
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (server, chat) = chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Gated,
        "无 embedder → Gated（检索前提缺席）"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "零 LLM 调用"
    );
    for id in [&old.id, &new.id] {
        assert_eq!(
            lt.store.get_memory(id).await.unwrap().unwrap().status,
            MemoryStatus::Active
        );
    }
}

/// ⑥ 失败分类——查询嵌入 HTTP 5xx：检索前提失败 → `RetrievalError`
/// 计数跳过（不 Err、不触达对账 LLM、不动记忆）。
#[tokio::test]
async fn embed_http_5xx_counts_retrieval_error() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(500).set_body_string("embed upstream boom"))
        .mount(&server)
        .await;
    lt.set_embedder(Some(embedder_for(&server.uri())));
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (chat_server, chat) =
        chat_returning(r#"{"verdict":"consistent","reason":"不该被调用"}"#).await;
    assert_eq!(
        cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await,
        Outcome::RetrievalError,
        "嵌入失败 = 检索前提失败（归既有 RetrievalError 分类）"
    );
    assert!(
        chat_server.received_requests().await.unwrap().is_empty(),
        "嵌入失败不触达对账 LLM"
    );
    for id in [&old.id, &new.id] {
        assert_eq!(
            lt.store.get_memory(id).await.unwrap().unwrap().status,
            MemoryStatus::Active
        );
    }
    assert!(versions_of(dir.path(), &new.id).is_empty());
}

/// ⑥ 失败分类——对账 LLM 面：HTTP 5xx → LlmError 计数跳过（不 Err、
/// 不动记忆）；ChatClient 不可达 → 同 skip（钩子在 encode 主路内，整轮
/// Err 会丢 encode 产出）；坏 JSON →
/// ParseFail；supersede 缺 old / old 序号越界 → ParseFail 不动作。
#[tokio::test]
async fn failure_classes_skip_without_blocking_or_actions() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    // HTTP 5xx → LlmError，记忆不动
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .mount(&server)
        .await;
    let chat = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
    assert_eq!(
        cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await,
        Outcome::LlmError
    );
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );

    // 不可达（连接被拒）→ 同 LlmError skip（不是 Err）
    let dead = dead_chat();
    assert_eq!(
        cross_check(&lt, &dead, &new, OWNER, false, true, &mut 0).await,
        Outcome::LlmError,
        "不可达在 on-write 钩子是单条 skip（encode 主路优先）"
    );

    // 坏 JSON → ParseFail
    let (_s, chat) = chat_returning("这不是 JSON 对象（坏输出演示）").await;
    assert_eq!(
        cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await,
        Outcome::ParseFail
    );

    // supersede 缺 old 字段 / old 序号越界（0 与 99）→ ParseFail 不动作
    for raw in [
        r#"{"verdict":"supersede","reason":"矛盾"}"#,
        r#"{"verdict":"supersede","reason":"矛盾","old":0}"#,
        r#"{"verdict":"supersede","reason":"矛盾","old":99}"#,
    ] {
        let (_s, chat) = chat_returning(raw).await;
        assert_eq!(
            cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await,
            Outcome::ParseFail,
            "坏 old 序号按解析失败计：{raw}"
        );
    }

    // 全部失败路走完后：双 active、零版本、零 approved 事件
    for id in [&old.id, &new.id] {
        let got = lt.store.get_memory(id).await.unwrap().unwrap();
        assert_eq!(got.status, MemoryStatus::Active);
        assert!(versions_of(dir.path(), id).is_empty());
    }
    assert!(approved_payloads(dir.path()).is_empty());
}

/// unverifiable：依据不足 → 不动作（仅计数——横向对账的"诚实不裁"，
/// conflict 安全阀保留给 new_suspect；conflicts 表同不落——横向两造
/// 俱在，不占裁决队列）。
#[tokio::test]
async fn unverifiable_takes_no_action() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型 pnpm", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "选型 npm", "本仓库统一用 npm 管理依赖。").await;

    let (_s, chat) = chat_returning(r#"{"verdict":"unverifiable","reason":"依据不足"}"#).await;
    assert_eq!(
        cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await,
        Outcome::Decided(Verdict::Unverifiable)
    );
    for id in [&old.id, &new.id] {
        assert_eq!(
            lt.store.get_memory(id).await.unwrap().unwrap().status,
            MemoryStatus::Active
        );
        assert!(versions_of(dir.path(), id).is_empty());
    }
    assert_conflicts_empty(&lt, "横向 unverifiable 不落矛盾行").await;
}

/// 一条人写 active 记忆（sources 空——无 dream 指针；不对称判据的人侧形态）。
async fn human_active_memory(
    lt: &Lingtai,
    scope: &str,
    title: &str,
    body: &str,
) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: scope.into(),
        title: Some(title.into()),
        body: body.into(),
        confidence: 0.9,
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

/// 批 15 B1 来源不对称门：dream 新条 supersede 人写旧条（sources 空）
/// → 降级 NewSuspect（旧条不动、新条 conflict、落矛盾行）；人写新条
/// 同场景 → 旧径直接归档（人纠正机器不被拦截）。
#[tokio::test]
async fn supersede_source_asymmetry_gates_dream_new_over_human_old() {
    // 阶段一：dream 新条（new_is_dream=true）× 人写旧条 → 降级人审
    {
        let dir = tempfile::tempdir().unwrap();
        let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
        let old = human_active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await;
        seed_vector(&lt, &old.id, NEAR).await;
        let new = active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await;

        let (_server, chat) =
            chat_returning(r#"{"verdict":"supersede","reason":"新更可信","old":1}"#).await;
        let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
        assert_eq!(
            outcome,
            Outcome::Decided(Verdict::NewSuspect {
                old_id: Some(old.id.clone())
            }),
            "不对称 supersede 降级 NewSuspect"
        );
        assert_eq!(
            lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "人写旧条不被 dream 新条归档"
        );
        assert_eq!(
            lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
            MemoryStatus::Conflict,
            "dream 新条置 conflict 进人审"
        );
    }
    // 阶段二：人写新条（new_is_dream=false）× 同场景 → 旧径直接归档
    {
        let dir = tempfile::tempdir().unwrap();
        let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
        let old = human_active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await;
        seed_vector(&lt, &old.id, NEAR).await;
        let new = human_active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await;

        let (_server, chat) =
            chat_returning(r#"{"verdict":"supersede","reason":"新更可信","old":1}"#).await;
        let outcome = cross_check(&lt, &chat, &new, OWNER, false, false, &mut 0).await;
        assert_eq!(
            outcome,
            Outcome::Decided(Verdict::SupersedeOld {
                old_id: old.id.clone()
            }),
            "人写新条照旧径（人纠正机器不拦截）"
        );
        assert_eq!(
            lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
            MemoryStatus::Archived,
            "旧径归档生效"
        );
    }
}

/// M105 时间倒挂硬守卫：旧条事件 2025-06-01、新条事件 2024-01-01
/// （旧晚于新），LLM 仍裁 supersede → 代码级守卫拦下降级 NewSuspect：
/// 旧条不动（Active、零版本、零 approved 事件）、新条 conflict、
/// conflicts 行 evidence 带降级标注（双日期在场可 grep）。
#[tokio::test]
async fn supersede_inverted_event_time_downgrades_to_new_suspect() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let told = upsert_transcript_at(
        &lt,
        "s-old",
        "2025-06-01T09:00:00Z",
        "旧会话：统一用 pnpm。",
    )
    .await;
    let old = active_memory_with_sources(
        &lt,
        SCOPE,
        "选型 pnpm",
        "本仓库统一用 pnpm 管理依赖。",
        vec![legacy_pointer(&told)],
    )
    .await;
    seed_vector(&lt, &old.id, NEAR).await;
    let tnew =
        upsert_transcript_at(&lt, "s-new", "2024-01-01T09:00:00Z", "新会话：统一用 npm。").await;
    let new = active_memory_with_sources(
        &lt,
        SCOPE,
        "选型 npm",
        "本仓库统一用 npm 管理依赖。",
        vec![legacy_pointer(&tnew)],
    )
    .await;

    let (_s, chat) =
        chat_returning(r#"{"verdict":"supersede","reason":"pnpm 被 npm 取代","old":1}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::NewSuspect {
            old_id: Some(old.id.clone())
        }),
        "时间倒挂 → supersede 降级 NewSuspect"
    );
    // 旧条不动（守卫拦下归档动作）
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Active
    );
    assert!(versions_of(dir.path(), &old.id).is_empty());
    assert!(approved_payloads(dir.path()).is_empty());
    // 新条 conflict 进人审 + evidence 带降级标注与双日期
    assert_eq!(
        lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
        MemoryStatus::Conflict
    );
    let rows = lt.store.list_conflicts(None, &[], 10, 0).await.unwrap();
    assert_eq!(rows.len(), 1);
    let evidence = rows[0].evidence.as_deref().unwrap_or_default();
    assert!(evidence.contains("downgraded"), "降级标注在案：{evidence}");
    assert!(
        evidence.contains("2025-06-01"),
        "旧条日期入 evidence：{evidence}"
    );
    assert!(
        evidence.contains("2024-01-01"),
        "新条日期入 evidence：{evidence}"
    );
}

/// M105 时间正序放行 + event_date payload 面：旧条事件 2024-01-01 早于
/// 新条 2025-06-01 → supersede 照旧归档；user JSON 新条面与近邻面各带
/// 事件日期（T1 交付物——prompt 判据数据源契约锁定）。
#[tokio::test]
async fn supersede_ordered_event_time_archives_and_payload_carries_event_dates() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let told = upsert_transcript_at(
        &lt,
        "s-old",
        "2024-01-01T09:00:00Z",
        "旧会话：统一用 pnpm。",
    )
    .await;
    let old = active_memory_with_sources(
        &lt,
        SCOPE,
        "选型 pnpm",
        "本仓库统一用 pnpm 管理依赖。",
        vec![legacy_pointer(&told)],
    )
    .await;
    seed_vector(&lt, &old.id, NEAR).await;
    let tnew =
        upsert_transcript_at(&lt, "s-new", "2025-06-01T09:00:00Z", "新会话：统一用 npm。").await;
    let new = active_memory_with_sources(
        &lt,
        SCOPE,
        "选型 npm",
        "本仓库统一用 npm 管理依赖。",
        vec![legacy_pointer(&tnew)],
    )
    .await;

    let (server, chat) =
        chat_returning(r#"{"verdict":"supersede","reason":"pnpm 被 npm 取代","old":1}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::SupersedeOld {
            old_id: old.id.clone()
        }),
        "时间正序 → supersede 照常成立"
    );
    assert_eq!(
        lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
        MemoryStatus::Archived
    );
    assert_eq!(approved_payloads(dir.path()).len(), 1);

    // payload event_date 双面在场：新条面 = 新条事件日期、近邻面 = 旧条
    let reqs = server.received_requests().await.expect("captured requests");
    let user = user_json_of(&reqs[0]);
    assert_eq!(
        user["new_memory"]["event_date"],
        json!("2025-06-01"),
        "新条面 event_date = 事件时间日期面"
    );
    assert_eq!(
        user["neighbors"][0]["event_date"],
        json!("2024-01-01"),
        "近邻面 event_date = 事件时间日期面"
    );
}

/// 把一条已有记忆置顶：照旧行重建待写入形态，只把置顶位置真。
async fn pin(lt: &Lingtai, m: &lingtai_types::model::Memory) {
    lt.update(
        &m.id,
        &NewMemory {
            type_: m.type_.clone(),
            scope: m.scope.clone(),
            title: m.title.clone(),
            body: m.body.clone(),
            confidence: m.confidence,
            status: m.status.clone(),
            tags: m.tags.clone(),
            sources: m.sources.clone(),
            expires_at: m.expires_at.clone(),
            trigger_at: m.trigger_at.clone(),
            fired_at: m.fired_at.clone(),
            occurred_at: Some(m.occurred_at.clone()),
            pinned: Some(true),
        },
        "human:hjx",
        "pin",
    )
    .await
    .unwrap();
}

/// 置顶门：旧条是人置顶的常驻记忆——dream 新条与人写新条的 supersede 都
/// 降级 NewSuspect（新条 conflict 进人审），旧条不动。
#[tokio::test]
async fn supersede_pinned_old_downgrades_to_new_suspect() {
    for new_is_dream in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
        // 旧条的来源跟着新条走：dream 新条配 dream 旧条（人写旧条会先被来源
        // 不对称门降级，置顶门得不到检验），人写新条配人写旧条
        let old = if new_is_dream {
            active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await
        } else {
            human_active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await
        };
        pin(&lt, &old).await;
        seed_vector(&lt, &old.id, NEAR).await;
        let new = if new_is_dream {
            active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await
        } else {
            human_active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await
        };

        let (_server, chat) =
            chat_returning(r#"{"verdict":"supersede","reason":"新更可信","old":1}"#).await;
        let outcome = cross_check(&lt, &chat, &new, OWNER, false, new_is_dream, &mut 0).await;
        assert_eq!(
            outcome,
            Outcome::Decided(Verdict::NewSuspect {
                old_id: Some(old.id.clone())
            }),
            "置顶旧条的 supersede 降级 NewSuspect（new_is_dream={new_is_dream}）"
        );
        assert_eq!(
            lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "置顶旧条不被归档"
        );
        assert_eq!(
            lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
            MemoryStatus::Conflict,
            "新条置 conflict 进人审"
        );
    }
}

/// 近邻回表是维护性读：横向对账取近邻全文走静默读——对账走到裁决（coexist、
/// 不动作）之后近邻行的 `last_accessed_at` 仍为空（访问信号只来自真实的检索命中
/// 与读取，不来自 dream 的后台对账）。
#[tokio::test]
async fn neighbor_fetch_does_not_touch_recency() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await;
    assert_eq!(
        lt.store
            .get_memory_quiet(&old.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "夹具自证：起初未触 recency"
    );

    let (_server, chat) = chat_returning(r#"{"verdict":"coexist","reason":"依据"}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::Coexist),
        "走到裁决 = 近邻已回表"
    );

    assert_eq!(
        lt.store
            .get_memory_quiet(&old.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "对账取近邻全文不触该行 last_accessed_at"
    );
}
