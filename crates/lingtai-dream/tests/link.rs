//! 链接级（link_pass，M21 spec §12.17，R-M21-2）行为测试：两阶段产边
//! （候选纯规则 knn + LLM 确认/降级规则边）、无 embedder 整体 skip、
//! 逐 owner 水位（`lk:o:<owner>`）二轮不重扫、无向量屏障防饥饿、
//! 跨 scope 不产边、`dream.link` 事件逐 owner 落库。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lingtai_core::Lingtai;
use lingtai_core::index::MemFilter;
use lingtai_core::llm::{ChatCfg, ChatClient, EmbedCfg};
use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
use lingtai_core::vector::Embedder;
use lingtai_dream::link::link_memo_key;
use lingtai_dream::link_pass;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// 开 dims=2 实例（knn 走 2 维向量，同 merge/upgrade 测试先例）。
fn open_lt(dir: &Path) -> Arc<Lingtai> {
    Arc::new(Lingtai::open_with_dims(dir, 2).unwrap())
}

/// 挂 mock embedder（link pass 只探测在场性不发嵌入请求；mount 保险）。
async fn attach_embedder(lt: &Lingtai) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"index": 0, "embedding": [0.1, 0.2]}]
        })))
        .mount(&server)
        .await;
    lt.set_embedder(Some(
        Embedder::new(&EmbedCfg {
            base_url: server.uri(),
            model: "test-embed-model".into(),
            api_key: None,
            dims: None,
        })
        .unwrap(),
    ));
    server
}

/// 假 chat：`/chat/completions` 恒回 `assistant_content`（200）。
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
    }
}

/// 一条 active 记忆（2ms 间隔保证 created_at/ULID 严格递增——先加者较早）。
async fn add_mem(lt: &Lingtai, scope: &str, title: &str, body: &str) -> Memory {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: Some(title.into()),
            body: body.into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:file:notes/x.md".into()],
        })
        .await
        .unwrap();
    std::thread::sleep(Duration::from_millis(2));
    m
}

/// 边集读取（hop=1，含种子边）。
async fn edges_of(lt: &Lingtai, ids: &[String]) -> Vec<lingtai_core::backend::Edge> {
    lt.store.edges_for(ids, 1).await.unwrap()
}

/// 直查 events 表全部 dream.link payload（list_recent_events 不回 payload，
/// 同 merge 测试先例以独立连接只读直查；at 升序）。
fn dream_link_payloads(data_dir: &Path) -> Vec<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT payload FROM events WHERE kind = 'dream.link'
             ORDER BY at ASC, id ASC",
        )
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
        .collect()
}

/// 边端点无序对（canonical 序断言用）。
fn pair_of(e: &lingtai_core::backend::Edge) -> (String, String) {
    (e.src_id.clone(), e.dst_id.clone())
}

/// ① 无 embedder → 整体 skip：skipped_reason 记 "no embedder"，零写入
/// （零边、零水位、零事件）、零报错——即使向量行在场（skip 判据是
/// embedder 在场性，不是向量存量）。
#[tokio::test]
async fn no_embedder_skips_whole_pass_zero_writes() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    let a = add_mem(
        &lt,
        "personal:default",
        "治理甲",
        "连接池耗尽用 pgbouncer 缓解。",
    )
    .await;
    let b = add_mem(
        &lt,
        "personal:default",
        "治理乙",
        "连接池经常耗尽，部署 pgbouncer。",
    )
    .await;
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.98, 0.12])
        .await
        .unwrap();

    let rep = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert_eq!(rep.skipped_reason.as_deref(), Some("no embedder"));
    assert_eq!(
        (
            rep.owners,
            rep.candidates,
            rep.confirmed,
            rep.rejected,
            rep.rule_fallback
        ),
        (0, 0, 0, 0, 0),
        "skip 态全零"
    );
    assert!(edges_of(&lt, &[a.id, b.id]).await.is_empty(), "零边");
    assert!(
        lt.store
            .get_dream_state(&link_memo_key("default"))
            .await
            .unwrap()
            .is_none(),
        "零水位写入"
    );
    assert!(dream_link_payloads(dir.path()).is_empty(), "零事件");
}

/// ② 候选纯规则（无 LLM）：近邻对（余弦 ≥ sim_floor）互为候选；正交对
/// 被分阈挡在候选外；首扫全量种子各向成对（A→B 与 B→A 两候选）。
#[tokio::test]
async fn pure_rule_candidates_gated_by_sim_floor() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    attach_embedder(&lt).await;
    let a = add_mem(
        &lt,
        "personal:default",
        "治理甲",
        "连接池耗尽用 pgbouncer 缓解。",
    )
    .await;
    let b = add_mem(
        &lt,
        "personal:default",
        "治理乙",
        "连接池经常耗尽，部署 pgbouncer。",
    )
    .await;
    let d = add_mem(
        &lt,
        "personal:default",
        "无关项",
        "正交主题：文档排版约定。",
    )
    .await;
    lt.store.upsert_vector(&a.id, 2, &[1.0, 0.0]).await.unwrap();
    lt.store.upsert_vector(&b.id, 2, &[0.9, 0.1]).await.unwrap();
    lt.store.upsert_vector(&d.id, 2, &[0.0, 1.0]).await.unwrap();

    let rep = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert_eq!(rep.candidates, 2, "A→B 与 B→A；正交 D 两侧都过不了分阈");
    assert_eq!(rep.rule_fallback, 2, "chat 缺席：候选全部降级规则边");
    let edges = edges_of(&lt, &[a.id.clone(), b.id.clone(), d.id.clone()]).await;
    assert_eq!(edges.len(), 1, "canonical 无向边只一条，D 不入任何边");
    let (s, d_) = pair_of(&edges[0]);
    assert_eq!(
        std::collections::BTreeSet::from([s, d_]),
        std::collections::BTreeSet::from([a.id.clone(), b.id.clone()])
    );
}

/// ③ chat 在场：LLM 判定确认/拒绝两分支——确认对产 LLM weight/reason 边，
/// 拒绝对不产边；候选对按分降序入 prompt。
#[tokio::test]
async fn chat_confirms_and_rejects_branches() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    attach_embedder(&lt).await;
    // 两条旧邻居（水位预推到 B2.created_at → 只 A 是本轮种子）
    let b1 = add_mem(&lt, "personal:default", "邻居一", "连接池治理：pgbouncer。").await;
    let b2 = add_mem(&lt, "personal:default", "邻居二", "日志治理：结构化输出。").await;
    let a = add_mem(
        &lt,
        "personal:default",
        "新记忆",
        "连接池又耗尽了，复盘结论。",
    )
    .await;
    lt.store
        .set_dream_state(&link_memo_key("default"), &b2.created_at)
        .await
        .unwrap();
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b1.id, 2, &[0.98, 0.12])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b2.id, 2, &[0.9, 0.3])
        .await
        .unwrap();

    // B1 余弦 (~0.99998) > B2 (~0.976)：prompt 候选序 [B1, B2] → 判定对位
    let (server, chat) = chat_returning(
        r#"[{"related":true,"weight":0.8,"reason":"同属连接池治理主题"},
            {"related":false,"reason":"日志与连接池主题无关"}]"#,
    )
    .await;
    let rep = link_pass(Arc::clone(&lt), Some(chat), 8, 0.35)
        .await
        .unwrap();
    assert_eq!(
        rep.candidates, 2,
        "只有新记忆 A 作种子，两个邻居都在 top_n 且过阈"
    );
    assert_eq!((rep.confirmed, rep.rejected, rep.rule_fallback), (1, 1, 0));

    let edges = edges_of(&lt, std::slice::from_ref(&a.id)).await;
    assert_eq!(edges.len(), 1, "确认对一条边；拒绝对不产边");
    let e = &edges[0];
    assert_eq!(
        std::collections::BTreeSet::from([e.src_id.clone(), e.dst_id.clone()]),
        std::collections::BTreeSet::from([a.id.clone(), b1.id.clone()])
    );
    assert!((e.weight - 0.8).abs() < 1e-9, "LLM weight 落边");
    assert!(
        e.reason.contains("连接池治理"),
        "LLM reason 落边：{}",
        e.reason
    );

    // 请求形状：单块单调用，候选对 id+title 入 user payload
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1, "一轮一块一次 LLM 调用");
    let body: serde_json::Value = serde_json::from_slice(reqs[0].body.as_slice()).unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let cands = payload["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 2, "两个候选对（分降序）");
    assert_eq!(cands[0]["a"]["id"], serde_json::json!(a.id));
    assert_eq!(cands[0]["b"]["id"], serde_json::json!(b1.id));
    assert!(cands[0]["a"]["body"].as_str().unwrap().contains("复盘"));
    assert_eq!(cands[1]["b"]["id"], serde_json::json!(b2.id));
}

/// ④ chat 缺席 → 降级纯规则边：weight 恒 0.5、reason 恒 `rule:knn`，
/// 不报错（降级铁则）。
#[tokio::test]
async fn chat_absent_degrades_to_rule_edges() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    attach_embedder(&lt).await;
    // 预推水位使只有一条新记忆 → 单候选单边，断言面最小
    let b = add_mem(&lt, "personal:default", "旧记忆", "旧主题：连接池治理。").await;
    let a = add_mem(&lt, "personal:default", "新记忆", "新复盘：连接池再治理。").await;
    lt.store
        .set_dream_state(&link_memo_key("default"), &b.created_at)
        .await
        .unwrap();
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.98, 0.12])
        .await
        .unwrap();

    let rep = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert_eq!(rep.candidates, 1);
    assert_eq!(rep.rule_fallback, 1);
    assert_eq!((rep.confirmed, rep.rejected), (0, 0));
    let edges = edges_of(&lt, std::slice::from_ref(&a.id)).await;
    assert_eq!(edges.len(), 1);
    assert!((edges[0].weight - 0.5).abs() < 1e-9, "降级边 weight 恒 0.5");
    assert_eq!(edges[0].reason, "rule:knn", "降级边 reason 恒 rule:knn");
}

/// ⑤ 水位：已处理记忆二轮不重扫——`lk:o:default` 推进到处理窗内本人
/// 记忆最大 created_at；稳态轮（无新记忆）全零安静；新记忆只带自身候选。
#[tokio::test]
async fn watermark_advances_and_second_round_skips_processed() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    attach_embedder(&lt).await;
    let b = add_mem(&lt, "personal:default", "治理乙", "连接池部署 pgbouncer。").await;
    let a = add_mem(&lt, "personal:default", "治理甲", "连接池耗尽复盘。").await;
    lt.store
        .upsert_vector(&b.id, 2, &[0.98, 0.12])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();

    let (server, chat) = chat_returning(r#"[{"related":true,"weight":0.7,"reason":"相关"}]"#).await;
    // 轮 1：双种子互为候选（2 对 → 1 块 1 调用）
    let rep = link_pass(Arc::clone(&lt), Some(chat.clone()), 8, 0.35)
        .await
        .unwrap();
    assert_eq!(rep.candidates, 2);
    assert_eq!(
        lt.store
            .get_dream_state(&link_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(a.created_at.as_str()),
        "水位 = 处理窗内本人记忆最大 created_at"
    );

    // 轮 2（稳态）：无新记忆 → 全零安静、零 LLM、水位不动
    let rep2 = link_pass(Arc::clone(&lt), Some(chat.clone()), 8, 0.35)
        .await
        .unwrap();
    assert_eq!(
        (
            rep2.owners,
            rep2.candidates,
            rep2.confirmed,
            rep2.rejected,
            rep2.rule_fallback
        ),
        (1, 0, 0, 0, 0),
        "稳态轮全零"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // 轮 3：新记忆 C 正交于全员（零候选）→ 不重扫 A/B（LLM 调用数不变），
    // 水位推进到 C
    let c = add_mem(&lt, "personal:default", "正交项", "文档排版约定。").await;
    lt.store.upsert_vector(&c.id, 2, &[0.0, 1.0]).await.unwrap();
    let rep3 = link_pass(Arc::clone(&lt), Some(chat), 8, 0.35)
        .await
        .unwrap();
    assert_eq!(
        rep3.candidates, 0,
        "C 正交零候选；A/B 不重扫（否则 ≥2 候选）"
    );
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "无新 LLM 调用"
    );
    assert_eq!(
        lt.store
            .get_dream_state(&link_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(c.created_at.as_str())
    );
}

/// ⑥ 防饥饿（R-M18-9 同款纪律，created_at 域适配）：无向量的新记忆是
/// 水位屏障——水位只推到首个屏障前（无向量 = 未处理，恒 > 水位；嵌入
/// 落库〔encode spawn 竞态〕后下一轮补扫，不被永久跳过）。
#[tokio::test]
async fn vectorless_seed_holds_watermark_until_embedded() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    attach_embedder(&lt).await;
    let a = add_mem(&lt, "personal:default", "有向量", "连接池耗尽复盘。").await;
    let b = add_mem(&lt, "personal:default", "无向量", "连接池再耗尽复盘。").await;
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    // B 无向量（嵌入未落）：本轮处理 A、屏障 B

    let rep = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert_eq!(rep.candidates, 0, "A 单种子无近邻（B 无向量不入 knn）");
    assert_eq!(
        lt.store
            .get_dream_state(&link_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(a.created_at.as_str()),
        "水位停在屏障前（B.created_at > 水位 → B 未被永久跳过）"
    );

    // 嵌入落库（竞态消除）→ 下一轮 B 补扫产边，水位推过 B
    lt.store
        .upsert_vector(&b.id, 2, &[0.98, 0.12])
        .await
        .unwrap();
    let rep2 = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert_eq!(
        rep2.candidates, 1,
        "B 补扫：B→A 单候选（A 已过水位不再作种子）"
    );
    let edges = edges_of(&lt, &[a.id.clone(), b.id.clone()]).await;
    assert_eq!(edges.len(), 1, "补扫产边 A-B");
    assert_eq!(edges[0].reason, "rule:knn");
    assert_eq!(
        lt.store
            .get_dream_state(&link_memo_key("default"))
            .await
            .unwrap()
            .as_deref(),
        Some(b.created_at.as_str())
    );
}

/// ⑥b 跨 owner 水位隔离（R-M18-3 纪律的 created_at 域同款）：他人 scope
/// 的新记忆不得推高本人水位——各 owner 水位恒为本人处理窗最大值。
#[tokio::test]
async fn owner_watermarks_advance_independently() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    attach_embedder(&lt).await;
    let a1 = add_mem(&lt, "personal:alice", "alice 甲", "连接池治理。").await;
    let b1 = add_mem(&lt, "personal:bob", "bob 甲", "连接池治理。").await;
    let a2 = add_mem(&lt, "personal:alice", "alice 乙", "连接池复盘。").await;
    for (m, v) in [
        (&a1, [0.99f32, 0.1]),
        (&b1, [0.99, 0.1]),
        (&a2, [0.98, 0.12]),
    ] {
        lt.store.upsert_vector(&m.id, 2, &v).await.unwrap();
    }

    let rep = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert_eq!(rep.owners, 2);
    assert_eq!(
        lt.store
            .get_dream_state(&link_memo_key("alice"))
            .await
            .unwrap()
            .as_deref(),
        Some(a2.created_at.as_str()),
        "alice 水位 = 本人最大 created_at（bob 更晚的行不推高）"
    );
    assert_eq!(
        lt.store
            .get_dream_state(&link_memo_key("bob"))
            .await
            .unwrap()
            .as_deref(),
        Some(b1.created_at.as_str())
    );
}

/// ⑦+⑧ 多 owner 世界：边两端恒同 scope（跨 scope 防御——knn 下推 scope
/// 后理论不出，边集机器级复核）；`dream.link` 事件逐 owner 各一条，
/// payload 带 owner 键与计数（additive）。
#[tokio::test]
async fn events_land_per_owner_and_edges_stay_in_scope() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    attach_embedder(&lt).await;
    let a1 = add_mem(&lt, "personal:alice", "alice 甲", "连接池治理。").await;
    let a2 = add_mem(&lt, "personal:alice", "alice 乙", "连接池复盘。").await;
    // bob 的向量与 alice 近邻同向——knn 若漏 scope 下推会跨库成对（防御面）
    let b1 = add_mem(&lt, "personal:bob", "bob 甲", "连接池治理。").await;
    let b2 = add_mem(&lt, "personal:bob", "bob 乙", "连接池复盘。").await;
    for (m, v) in [
        (&a1, [0.99f32, 0.1]),
        (&a2, [0.98, 0.12]),
        (&b1, [0.99, 0.1]),
        (&b2, [0.98, 0.12]),
    ] {
        lt.store.upsert_vector(&m.id, 2, &v).await.unwrap();
    }

    let rep = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert_eq!(rep.owners, 2);
    assert_eq!(rep.candidates, 4, "各 owner 内部互为候选（2+2），跨库零对");

    let edges = edges_of(
        &lt,
        &[a1.id.clone(), a2.id.clone(), b1.id.clone(), b2.id.clone()],
    )
    .await;
    assert_eq!(edges.len(), 2, "alice 一条 + bob 一条");
    for e in &edges {
        let (ss, ds) = (
            lt.store
                .get_memory_quiet(&e.src_id)
                .await
                .unwrap()
                .unwrap()
                .scope,
            lt.store
                .get_memory_quiet(&e.dst_id)
                .await
                .unwrap()
                .unwrap()
                .scope,
        );
        assert_eq!(ss, ds, "边两端恒同 scope（R-M21-5）");
    }

    let payloads = dream_link_payloads(dir.path());
    assert_eq!(payloads.len(), 2, "dream.link 逐 owner 一条");
    let owners: Vec<&str> = payloads
        .iter()
        .map(|p| p["owner"].as_str().unwrap())
        .collect();
    assert_eq!(owners, vec!["alice", "bob"], "owner 键 additive");
    for p in &payloads {
        assert_eq!(p["candidates"], serde_json::json!(2));
        assert_eq!(p["rule_fallback"], serde_json::json!(2));
        assert_eq!(p["confirmed"], serde_json::json!(0));
        assert_eq!(p["rejected"], serde_json::json!(0));
    }
}

/// ⑨ 端到端闭环（M22 spec §12.18，R-M22-3-①，M21 终审点名项）：
/// link_pass 产的边被 hybrid_search 图路真实消费。种高相似对 A-B
/// （余弦 ~0.96 ≥ 0.35）+ 35 条挤占向量路 top-30 召回窗的填充项——B 对
/// 查询向量余弦 ~0.74 排 36 位（窗外）、正文与查询零词重叠 → BM25/向量
/// 两路均不召回 B，图路是 B 的唯一浮现通道（对照才有效）。链路：
/// link_pass（无 chat → 降级规则边）→ `edges_for` 读回 A-B 边（weight
/// 0.5 / `rule:knn`）→ 图路开（`set_graph_weight(1.0)`）查询命中 A 时
/// 邻居 B 浮现 → 图路关（0.0）对照 B 不浮现（A 照常命中——B 的缺席
/// 归因图路，非查询失效）。
#[tokio::test]
async fn link_pass_to_search_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let lt = open_lt(dir.path());
    // mock 嵌入恒 [0.1, 0.2] = 查询向量（须绑活到检索完——server 掉了
    // 查询嵌入失败会整体降级纯 BM25，图路段不跑）
    let _server = attach_embedder(&lt).await;
    // A：查询「连接 耗尽」的 BM25 命中（正文含词）；向量对查询余弦
    // ~0.53 全库最低 → 不入向量路 top-30
    let a = add_mem(
        &lt,
        "personal:default",
        "连接池复盘",
        "连接池耗尽用 pgbouncer 缓解。",
    )
    .await;
    // B：A 的近邻（余弦 ~0.96 → link 产边）；对查询向量余弦 ~0.74 排
    // 36 位（30 窗外）、正文与查询零词重叠 → 两路均不召回
    let b = add_mem(
        &lt,
        "personal:default",
        "巡检手册",
        "数据库巡检手册附录补记。",
    )
    .await;
    // 35 条填充：向量贴查询方向互占 top-30 窗，正文与查询零词重叠
    for i in 0..35 {
        let f = add_mem(
            &lt,
            "personal:default",
            &format!("填充项{i:02}"),
            &format!("前端构建填充正文编号 {i:02}，内容互不相同。"),
        )
        .await;
        lt.store
            .upsert_vector(&f.id, 2, &[0.1, 0.2 + i as f32 * 0.001])
            .await
            .unwrap();
    }
    lt.store
        .upsert_vector(&a.id, 2, &[0.99, 0.1])
        .await
        .unwrap();
    lt.store
        .upsert_vector(&b.id, 2, &[0.9, 0.35])
        .await
        .unwrap();

    // link（无 chat → 候选全部降级规则边，降级铁则）
    let rep = link_pass(Arc::clone(&lt), None, 8, 0.35).await.unwrap();
    assert!(rep.rule_fallback >= 1, "降级规则边在场：{rep:?}");

    // 边读回：A-B 规则边一条（weight 恒 0.5 / reason 恒 rule:knn）
    let edges = edges_of(&lt, &[a.id.clone(), b.id.clone()]).await;
    assert!(!edges.is_empty(), "edges_for 读回 ≥1 边");
    let ab = edges
        .iter()
        .find(|e| {
            std::collections::BTreeSet::from([e.src_id.clone(), e.dst_id.clone()])
                == std::collections::BTreeSet::from([a.id.clone(), b.id.clone()])
        })
        .expect("A-B 边在读回边集中");
    assert!((ab.weight - 0.5).abs() < 1e-9, "降级规则边 weight 0.5");
    assert_eq!(ab.reason, "rule:knn");

    // 图路开：查询命中 A（BM25 路）→ 邻居 B 经图路浮现（B 的唯一通道）
    lt.set_graph_weight(1.0);
    let on = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 50)
        .await
        .unwrap();
    assert!(on.iter().any(|h| h.id == a.id), "查询命中 A：{on:?}");
    assert!(
        on.iter().any(|h| h.id == b.id),
        "图路开：link 产的边使邻居 B 浮现（M21 闭环契约）：{on:?}"
    );

    // 图路关（对照）：B 不浮现；A 照常命中
    lt.set_graph_weight(0.0);
    let off = lt
        .hybrid_search("连接 耗尽", &MemFilter::default(), 50)
        .await
        .unwrap();
    assert!(
        off.iter().any(|h| h.id == a.id),
        "对照仍命中 A（B 缺席归因图路，非查询失效）：{off:?}"
    );
    assert!(
        !off.iter().any(|h| h.id == b.id),
        "图路关：B 不浮现（对照）：{off:?}"
    );
}
